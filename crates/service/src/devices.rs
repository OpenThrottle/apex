//! `devices.*` (plan 01a2a1bd): the iOS Simulators, Android emulators and phones of this machine and of
//! those added over SSH ([`crate::device_sources`]), and those leased from a Simlock pool
//! ([`crate::device_pools`]), over [`ot_devices::DeviceHosts`]
//! (docs/devices.md).
//!
//! A device sends frames only while some stream of it is open, at the largest of their sizes. Closing the
//! last one stops the frames and never the device.
//!
//! A paired phone or remote app gets smaller frames, and fewer of them, than a client on this machine
//! ([`ViewerCap`]). A viewer whose connection cannot keep up skips frames rather than fall behind.
//!
//! A paired phone may list, watch and inspect devices, send them input, change their settings and take
//! screenshots, but not start or stop one ([`Service::local_only`]). Agents may call nothing here: they
//! have `devices.agent.*` ([`crate::agent_devices`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use jsonrpsee::core::SubscriptionResult;
use jsonrpsee::types::ErrorObjectOwned;
use jsonrpsee::{PendingSubscriptionSink, SubscriptionSink};
use ot_api::{
    ApiError, Base64Bytes, HostDevice, HostDeviceAccess, HostDeviceButton, HostDeviceChange,
    HostDeviceChoice, HostDeviceControl, HostDeviceControls, HostDeviceElement, HostDeviceInput,
    HostDeviceInspection, HostDeviceKind, HostDeviceKindStatus, HostDevicePermission,
    HostDeviceRequirement, HostDeviceRotation, HostDeviceScreenshot, HostDeviceSetting,
    HostDeviceSize, HostDeviceState, HostDeviceStream, HostDeviceTool, HostDeviceToolState,
    HostDeviceTouch, HostDevicesStatus, RpcResult,
};
use ot_devices::{
    Access, Button, Change, Control, Controls, DeviceId, DeviceKind, DeviceState, Error, Frame,
    FrameSize, Input, Inspection, Key, Modifiers, Requirement, Rotation, Screen, Setting,
    ToolState, ToolStatus, TouchPhase, Value, Viewer,
};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::{Caller, Service};

/// How long `devices.attach` waits. Under the 60 s a client waits for an answer; a first boot takes
/// longer.
pub(crate) const ATTACH_LIMIT: Duration = Duration::from_secs(45);
/// How long a device nobody watches stays connected after input. Connecting takes a second or more, and
/// the steps of a drag have to share one connection.
const LINGER: Duration = Duration::from_secs(30);

/// The most a stream sends its caller, whatever size it asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewerCap {
    /// The longest side of a frame, in pixels.
    longest_side: u32,
    /// The least time from one frame to the next.
    frame_gap: Duration,
}

/// A client on this machine: the most a device sends.
const LOCAL_CAP: ViewerCap = ViewerCap {
    longest_side: 4096,
    frame_gap: Duration::from_millis(16),
};
/// A paired phone or remote app. A phone's pane is about 1200 pixels high at the 2x the app asks for.
/// A busy screen is about 100 KB a frame there, so some 20 Mbit/s: easy on Wi-Fi.
const REMOTE_CAP: ViewerCap = ViewerCap {
    longest_side: 1280,
    frame_gap: Duration::from_millis(50),
};
/// How many messages may wait for a viewer's connection before its next frame waits too.
const QUEUED: usize = 2;
/// How often a waiting frame looks whether the connection caught up.
const QUEUE_CHECK: Duration = Duration::from_millis(5);
/// How often a stream that waits for its device looks whether a helper is being installed.
const PREPARING_CHECK: Duration = Duration::from_millis(250);
/// JPEG quality of a frame made smaller here, as `ot-devices` has it.
const SMALLER_QUALITY: u8 = 60;

impl ViewerCap {
    const fn of(caller: &Caller) -> Self {
        match caller {
            Caller::Local => LOCAL_CAP,
            Caller::Device(_) | Caller::Anonymous | Caller::Agent { .. } => REMOTE_CAP,
        }
    }

    fn size(self, asked: FrameSize) -> FrameSize {
        FrameSize {
            width: asked.width.min(self.longest_side),
            height: asked.height.min(self.longest_side),
        }
    }

    /// `frame` as this caller may have it: one another viewer asked for larger is made smaller. It is
    /// passed on as it is when it cannot be read.
    async fn frame(self, frame: Frame) -> Frame {
        if frame.width.max(frame.height) <= self.longest_side {
            return frame;
        }
        let (data, side) = (Arc::clone(&frame.data), self.longest_side);
        let made = tokio::task::spawn_blocking(move || smaller(&data, side)).await;
        match made.ok().flatten() {
            Some((data, width, height)) => Frame {
                data: data.into(),
                width,
                height,
                timestamp: frame.timestamp,
            },
            None => frame,
        }
    }
}

/// A base64 JPEG scaled to `side` pixels at its longest, and its size.
fn smaller(data: &str, side: u32) -> Option<(String, u32, u32)> {
    let jpeg = BASE64.decode(data).ok()?;
    let picture = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok()?;
    let picture = picture.thumbnail(side, side).into_rgb8();
    let mut made = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut made, SMALLER_QUALITY)
        .encode_image(&picture)
        .ok()?;
    Some((BASE64.encode(made), picture.width(), picture.height()))
}

/// The newest frame, not before `due` and not while the viewer's connection is still busy with what it
/// was sent: a frame queued there would only be late.
async fn next_frame(viewer: &mut Viewer, sink: &SubscriptionSink, due: Instant) -> Option<Frame> {
    tokio::time::sleep_until(due).await;
    while sink.max_capacity() - sink.capacity() > QUEUED {
        tokio::time::sleep(QUEUE_CHECK).await;
    }
    viewer.frame().await
}

/// The open streams, and the connections kept for input without one.
#[derive(Debug, Default)]
pub(crate) struct Devices {
    /// Each open stream's size, by the `viewer` its `attached` named.
    viewers: Mutex<HashMap<u64, watch::Sender<FrameSize>>>,
    last_viewer: AtomicU64,
    held: Mutex<HashMap<DeviceId, Held>>,
}

#[derive(Debug)]
struct Held {
    /// Only kept so that it stays open.
    _screen: Arc<Screen>,
    until: Instant,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Devices {
    /// Keep `screen` open until [`LINGER`] after its last input.
    fn hold(self: &Arc<Self>, id: DeviceId, screen: Arc<Screen>) {
        let held = Held {
            _screen: screen,
            until: Instant::now() + LINGER,
        };
        if lock(&self.held).insert(id.clone(), held).is_some() {
            // The one before it has a task that lets go of this one.
            return;
        }
        let devices = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let until = {
                    let mut held = lock(&devices.held);
                    match held.get(&id).map(|held| held.until) {
                        Some(until) if until > Instant::now() => until,
                        _ => {
                            held.remove(&id);
                            return;
                        }
                    }
                };
                tokio::time::sleep_until(until).await;
            }
        });
    }

    fn keep_holding(&self, id: &DeviceId) {
        if let Some(held) = lock(&self.held).get_mut(id) {
            held.until = Instant::now() + LINGER;
        }
    }
}

/// Drops a stream's size channel when the stream ends.
struct Unregister {
    devices: Arc<Devices>,
    viewer: u64,
}

impl Drop for Unregister {
    fn drop(&mut self) {
        lock(&self.devices.viewers).remove(&self.viewer);
    }
}

pub(crate) fn device_error(err: Error) -> ErrorObjectOwned {
    let said = err.to_string();
    match err {
        Error::NotFound(id) => ApiError::NotFound(format!("device {id}")),
        // What the user can do something about.
        Error::MissingTool(_)
        | Error::NotRunning(_)
        | Error::NotLeased(_)
        | Error::Starting(_)
        | Error::Physical(_)
        | Error::NotReady(_)
        | Error::NoButton(..)
        | Error::NoFold(_)
        | Error::NoKey(_)
        | Error::Install(..)
        | Error::Launch(..)
        | Error::NoMachine(_)
        | Error::NoPool(_)
        | Error::Offline(..)
        | Error::Refused(_) => ApiError::Invalid(said),
        Error::Boot(..)
        | Error::Shutdown(..)
        | Error::Return(..)
        | Error::Screen(..)
        | Error::Screenshot(..)
        | Error::Input(..)
        | Error::Fold(..)
        | Error::Controls(..)
        | Error::Change(..)
        | Error::Helper(..)
        | Error::Inspect(..) => ApiError::Internal(said),
    }
    .into()
}

pub(crate) fn device_id(id: &str) -> RpcResult<DeviceId> {
    id.parse()
        .map_err(|err: ot_devices::InvalidId| ApiError::Invalid(err.to_string()).into())
}

const fn wire_setting(setting: Setting) -> HostDeviceSetting {
    match setting {
        Setting::DarkMode => HostDeviceSetting::DarkMode,
        Setting::TextSize => HostDeviceSetting::TextSize,
        Setting::IncreaseContrast => HostDeviceSetting::IncreaseContrast,
        Setting::LayoutBounds => HostDeviceSetting::LayoutBounds,
        Setting::ShowTouches => HostDeviceSetting::ShowTouches,
        Setting::VoiceOver => HostDeviceSetting::VoiceOver,
        Setting::Location => HostDeviceSetting::Location,
        Setting::Permissions => HostDeviceSetting::Permissions,
        Setting::Push => HostDeviceSetting::Push,
        Setting::Orientation => HostDeviceSetting::Orientation,
        Setting::Wifi => HostDeviceSetting::Wifi,
        Setting::MobileData => HostDeviceSetting::MobileData,
        Setting::AirplaneMode => HostDeviceSetting::AirplaneMode,
    }
}

const fn setting(setting: HostDeviceSetting) -> Setting {
    match setting {
        HostDeviceSetting::DarkMode => Setting::DarkMode,
        HostDeviceSetting::TextSize => Setting::TextSize,
        HostDeviceSetting::IncreaseContrast => Setting::IncreaseContrast,
        HostDeviceSetting::LayoutBounds => Setting::LayoutBounds,
        HostDeviceSetting::ShowTouches => Setting::ShowTouches,
        HostDeviceSetting::VoiceOver => Setting::VoiceOver,
        HostDeviceSetting::Location => Setting::Location,
        HostDeviceSetting::Permissions => Setting::Permissions,
        HostDeviceSetting::Push => Setting::Push,
        HostDeviceSetting::Orientation => Setting::Orientation,
        HostDeviceSetting::Wifi => Setting::Wifi,
        HostDeviceSetting::MobileData => Setting::MobileData,
        HostDeviceSetting::AirplaneMode => Setting::AirplaneMode,
    }
}

fn wire_control(control: Control) -> HostDeviceControl {
    let (mut on, mut choice, mut unavailable) = (None, None, None);
    match control.value {
        Ok(Value::On(value)) => on = Some(value),
        Ok(Value::Choice(value)) => choice = Some(value),
        Ok(Value::Unknown) => {}
        Err(why) => unavailable = Some(why),
    }
    let choices = control.choices.iter().map(|choice| HostDeviceChoice {
        id: choice.id.to_owned(),
        label: choice.label.to_owned(),
    });
    HostDeviceControl {
        setting: wire_setting(control.setting),
        on,
        choice,
        choices: choices.collect(),
        unavailable,
    }
}

fn wire_controls(controls: Controls) -> HostDeviceControls {
    let permissions = controls.permissions.into_iter();
    HostDeviceControls {
        app: controls.app,
        controls: controls.controls.into_iter().map(wire_control).collect(),
        permissions: permissions
            .map(|permission| HostDevicePermission {
                id: permission.id,
                label: permission.label,
                granted: permission.granted,
                fixed: permission.fixed,
            })
            .collect(),
    }
}

fn wire_inspection(inspection: Inspection) -> HostDeviceInspection {
    let elements = inspection.elements.into_iter();
    HostDeviceInspection {
        app: inspection.app,
        width: inspection.width,
        height: inspection.height,
        elements: elements
            .map(|element| HostDeviceElement {
                depth: element.depth,
                role: element.role,
                label: element.label,
                x: element.x,
                y: element.y,
                width: element.width,
                height: element.height,
            })
            .collect(),
    }
}

fn change(change: HostDeviceChange) -> Change {
    match change {
        HostDeviceChange::Switch { setting: of, on } => Change::Switch {
            setting: setting(of),
            on,
        },
        HostDeviceChange::Choose {
            setting: of,
            choice,
        } => Change::Choose {
            setting: setting(of),
            choice,
        },
        HostDeviceChange::Location {
            latitude,
            longitude,
        } => Change::Location {
            latitude,
            longitude,
        },
        HostDeviceChange::ClearLocation => Change::ClearLocation,
        HostDeviceChange::Permission {
            app,
            permission,
            access,
        } => Change::Permission {
            app,
            permission,
            access: match access {
                HostDeviceAccess::Grant => Access::Grant,
                HostDeviceAccess::Revoke => Access::Revoke,
                HostDeviceAccess::Reset => Access::Reset,
            },
        },
        HostDeviceChange::Push { app, payload } => Change::Push { app, payload },
    }
}

fn frame_size(size: HostDeviceSize) -> RpcResult<FrameSize> {
    if size.width == 0 || size.height == 0 {
        return Err(ApiError::Invalid("a size must be at least 1 × 1 pixels".to_owned()).into());
    }
    Ok(FrameSize {
        width: size.width,
        height: size.height,
    })
}

pub(crate) fn wire_device(device: ot_devices::HostDevice) -> HostDevice {
    HostDevice {
        id: device.full_id().to_string(),
        name: device.name,
        kind: match device.kind {
            DeviceKind::IosSimulator => HostDeviceKind::IosSimulator,
            DeviceKind::AndroidEmulator => HostDeviceKind::AndroidEmulator,
            DeviceKind::AndroidPhysical => HostDeviceKind::AndroidPhysical,
        },
        os_version: device.os_version,
        state: match device.state {
            DeviceState::Shutdown => HostDeviceState::Shutdown,
            DeviceState::Booting => HostDeviceState::Booting,
            DeviceState::Booted => HostDeviceState::Booted,
        },
        foldable: device.foldable,
        problem: device.problem,
        host: device.machine,
        offline: device.offline,
    }
}

fn wire_tool(status: &ToolStatus) -> HostDeviceTool {
    let (state, detail) = match &status.state {
        ToolState::Ready => (HostDeviceToolState::Ready, None),
        ToolState::Missing => (HostDeviceToolState::Missing, None),
        ToolState::Unsupported => (HostDeviceToolState::Unsupported, None),
        ToolState::Failed(said) => (HostDeviceToolState::Failed, Some(said.clone())),
    };
    HostDeviceTool {
        requirement: match status.requirement {
            Requirement::Xcode => HostDeviceRequirement::Xcode,
            Requirement::Simulator => HostDeviceRequirement::Simulator,
            Requirement::PlatformTools => HostDeviceRequirement::PlatformTools,
            Requirement::Emulator => HostDeviceRequirement::Emulator,
            Requirement::Avd => HostDeviceRequirement::Avd,
        },
        state,
        fix: status.fix.map(str::to_owned),
        detail,
    }
}

/// The tools by the kind of device that needs them.
fn status_of(tools: &[ToolStatus]) -> HostDevicesStatus {
    let kinds: [(HostDeviceKind, &[Requirement]); 3] = [
        (
            HostDeviceKind::IosSimulator,
            &[Requirement::Xcode, Requirement::Simulator],
        ),
        (
            HostDeviceKind::AndroidEmulator,
            &[
                Requirement::PlatformTools,
                Requirement::Emulator,
                Requirement::Avd,
            ],
        ),
        (
            HostDeviceKind::AndroidPhysical,
            &[Requirement::PlatformTools],
        ),
    ];
    HostDevicesStatus {
        kinds: kinds
            .into_iter()
            .map(|(kind, needs)| {
                // One that waits for another tool is left out until that one is there.
                let tools: Vec<HostDeviceTool> = tools
                    .iter()
                    .filter(|status| needs.contains(&status.requirement))
                    .map(wire_tool)
                    .collect();
                HostDeviceKindStatus {
                    kind,
                    ready: tools
                        .iter()
                        .all(|tool| tool.state == HostDeviceToolState::Ready),
                    tools,
                }
            })
            .collect(),
    }
}

/// The key the DOM calls `name`.
fn key(name: &str) -> RpcResult<Key> {
    let mut letters = name.chars();
    Ok(match (name, letters.next(), letters.next()) {
        ("Enter", ..) => Key::Enter,
        ("Backspace", ..) => Key::Backspace,
        ("Delete", ..) => Key::Delete,
        ("Tab", ..) => Key::Tab,
        ("Escape", ..) => Key::Escape,
        ("ArrowUp", ..) => Key::Up,
        ("ArrowDown", ..) => Key::Down,
        ("ArrowLeft", ..) => Key::Left,
        ("ArrowRight", ..) => Key::Right,
        ("Home", ..) => Key::Home,
        ("End", ..) => Key::End,
        ("PageUp", ..) => Key::PageUp,
        ("PageDown", ..) => Key::PageDown,
        (_, Some(letter), None) => Key::Char(letter),
        _ => return Err(ApiError::Invalid(format!("{name:?} is not a key a device has")).into()),
    })
}

pub(crate) fn input(input: HostDeviceInput) -> RpcResult<Input> {
    Ok(match input {
        HostDeviceInput::Tap { x, y } => Input::Tap { x, y },
        HostDeviceInput::Touch { phase, x, y } => Input::Touch {
            phase: match phase {
                HostDeviceTouch::Down => TouchPhase::Down,
                HostDeviceTouch::Move => TouchPhase::Move,
                HostDeviceTouch::Up => TouchPhase::Up,
            },
            x,
            y,
        },
        HostDeviceInput::Scroll { x, y, dx, dy } => Input::Scroll { x, y, dx, dy },
        HostDeviceInput::Text { text } => Input::Text(text),
        HostDeviceInput::Key {
            key: name,
            modifiers,
        } => Input::Key {
            key: key(&name)?,
            modifiers: Modifiers {
                shift: modifiers.shift,
                control: modifiers.control,
                alt: modifiers.alt,
                meta: modifiers.meta,
            },
        },
    })
}

pub(crate) const fn rotation(rotation: HostDeviceRotation) -> Rotation {
    match rotation {
        HostDeviceRotation::Left => Rotation::Left,
        HostDeviceRotation::Right => Rotation::Right,
    }
}

pub(crate) const fn button(button: HostDeviceButton) -> Button {
    match button {
        HostDeviceButton::Home => Button::Home,
        HostDeviceButton::Back => Button::Back,
        HostDeviceButton::Recents => Button::Recents,
        HostDeviceButton::Power => Button::Power,
        HostDeviceButton::VolumeUp => Button::VolumeUp,
        HostDeviceButton::VolumeDown => Button::VolumeDown,
    }
}

/// A PNG's width and height, from its first chunk.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    let header = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?.get(8..16)?;
    let (width, height) = header.split_first_chunk()?;
    Some((
        u32::from_be_bytes(*width),
        u32::from_be_bytes(*height.first_chunk()?),
    ))
}

impl Service {
    pub(crate) async fn devices_status_now(&self) -> HostDevicesStatus {
        status_of(&self.config.devices.list_here().await.tools)
    }

    pub(crate) async fn devices_list_now(&self) -> Vec<HostDevice> {
        let listing = self.config.devices.list().await;
        self.keep_seen_devices().await;
        listing.devices.into_iter().map(wire_device).collect()
    }

    pub(crate) async fn devices_start_now(&self, id: &str) -> RpcResult<HostDevice> {
        self.local_only("start a device")?;
        let id = device_id(id)?;
        self.device_was_stopped(&id);
        let device = self.config.devices.boot(&id).await;
        device.map(wire_device).map_err(device_error)
    }

    pub(crate) async fn devices_attach_now(&self, id: &str) -> RpcResult<HostDevice> {
        let id = device_id(id)?;
        let host = &self.config.devices;
        let device = match tokio::time::timeout(ATTACH_LIMIT, host.attach(&id)).await {
            Ok(attached) => attached,
            Err(_) => host
                .running(&id)
                .await
                .map(|device| ot_devices::HostDevice {
                    // `simctl` already calls a simulator booted while its home screen is starting.
                    state: DeviceState::Booting,
                    ..device
                }),
        };
        device.map(wire_device).map_err(device_error)
    }

    pub(crate) async fn devices_stop_now(&self, id: &str) -> RpcResult<()> {
        self.local_only("shut down a device")?;
        let id = device_id(id)?;
        self.device_was_stopped(&id);
        let stopped = self.config.devices.shutdown(&id).await;
        stopped.map_err(device_error)
    }

    pub(crate) async fn devices_input_now(&self, id: &str, sent: HostDeviceInput) -> RpcResult<()> {
        let sent = input(sent)?;
        self.user_uses_device(&device_id(id)?);
        self.send_to_device(id, &sent).await
    }

    pub(crate) async fn devices_button_now(
        &self,
        id: &str,
        pressed: HostDeviceButton,
    ) -> RpcResult<()> {
        self.user_uses_device(&device_id(id)?);
        self.send_to_device(id, &Input::Button(button(pressed)))
            .await
    }

    pub(crate) async fn devices_rotate_now(
        &self,
        id: &str,
        rotation: HostDeviceRotation,
    ) -> RpcResult<()> {
        self.user_uses_device(&device_id(id)?);
        let turn = Input::Rotate(self::rotation(rotation));
        self.send_to_device(id, &turn).await
    }

    pub(crate) async fn devices_fold_now(&self, id: &str, folded: bool) -> RpcResult<()> {
        let id = device_id(id)?;
        self.user_uses_device(&id);
        let done = self.config.devices.fold(&id, folded).await;
        done.map_err(device_error)
    }

    pub(crate) async fn devices_controls_now(&self, id: &str) -> RpcResult<HostDeviceControls> {
        let read = self.config.devices.controls(&device_id(id)?).await;
        read.map(wire_controls).map_err(device_error)
    }

    pub(crate) async fn devices_change_now(
        &self,
        id: &str,
        asked: HostDeviceChange,
    ) -> RpcResult<()> {
        let id = device_id(id)?;
        self.user_uses_device(&id);
        let done = self.config.devices.change(&id, &change(asked)).await;
        done.map_err(device_error)
    }

    pub(crate) async fn devices_inspect_now(&self, id: &str) -> RpcResult<HostDeviceInspection> {
        let seen = self.config.devices.inspect(&device_id(id)?).await;
        seen.map(wire_inspection).map_err(device_error)
    }

    pub(crate) async fn send_to_device(&self, id: &str, input: &Input) -> RpcResult<()> {
        let id = device_id(id)?;
        let host = &self.config.devices;
        let screen = if let Some(screen) = host.opened(&id) {
            self.devices.keep_holding(&id);
            screen
        } else {
            let device = host.running(&id).await.map_err(device_error)?;
            if device.state == DeviceState::Booting {
                // Input that waits for a boot would land long after it was meant.
                return Err(device_error(Error::Starting(device.name)));
            }
            let screen = host.open(&id).await.map_err(device_error)?;
            self.devices.hold(id, Arc::clone(&screen));
            screen
        };
        screen.send(input).await.map_err(device_error)
    }

    pub(crate) async fn devices_screenshot_now(&self, id: &str) -> RpcResult<HostDeviceScreenshot> {
        let png = self.config.devices.screenshot(&device_id(id)?).await;
        let png = png.map_err(device_error)?;
        let (width, height) = png_size(&png)
            .ok_or_else(|| ApiError::Internal("the device's screenshot is not a PNG".to_owned()))?;
        Ok(HostDeviceScreenshot {
            width,
            height,
            data: Base64Bytes(png),
        })
    }

    pub(crate) fn devices_resize_now(&self, viewer: u64, size: HostDeviceSize) -> RpcResult<()> {
        let size = frame_size(size)?;
        match lock(&self.devices.viewers).get(&viewer) {
            Some(resize) => {
                resize.send_replace(size);
                Ok(())
            }
            None => Err(ApiError::NotFound("device stream".to_owned()).into()),
        }
    }

    pub(crate) async fn devices_stream_now(
        &self,
        pending: PendingSubscriptionSink,
        id: &str,
        size: HostDeviceSize,
    ) -> SubscriptionResult {
        let host = &self.config.devices;
        let cap = ViewerCap::of(&self.caller);
        let started = async {
            let (id, size) = (device_id(id)?, frame_size(size)?);
            let device = host.running(&id).await.map_err(device_error)?;
            RpcResult::Ok((id, size, device))
        };
        let (id, size, device) = match started.await {
            Ok(started) => started,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let key = self.devices.last_viewer.fetch_add(1, Ordering::SeqCst) + 1;
        let (resize, mut resized) = watch::channel(size);
        lock(&self.devices.viewers).insert(key, resize);
        let _registered = Unregister {
            devices: Arc::clone(&self.devices),
            viewer: key,
        };

        // Accepted before the device is ready: a boot takes longer than a client waits for an answer.
        let sink = pending.accept().await?;
        let send = |item: &HostDeviceStream| serde_json::value::to_raw_value(item);
        sink.send(send(&HostDeviceStream::Attached { viewer: key })?)
            .await?;
        let starting = device.state == DeviceState::Booting;
        let state = |device| HostDeviceStream::State {
            device: wire_device(device),
        };
        sink.send(send(&state(device))?).await?;

        let opened = {
            let open = async {
                let screen = host.open(&id).await?;
                let ready = if starting {
                    Some(host.running(&id).await?)
                } else {
                    None
                };
                let viewer = screen.watch(cap.size(*resized.borrow_and_update()))?;
                Ok::<_, Error>((viewer, ready))
            };
            tokio::pin!(open);
            let mut told = None;
            loop {
                tokio::select! {
                    () = sink.closed() => return Ok(()),
                    opened = &mut open => break opened,
                    () = tokio::time::sleep(PREPARING_CHECK) => {
                        let now = host.preparing(&id);
                        if now != told && let Some(message) = &now {
                            let message = message.clone();
                            sink.send(send(&HostDeviceStream::Preparing { message })?).await?;
                        }
                        told = now;
                    }
                }
            }
        };
        let (mut viewer, ready) = match opened {
            Ok(opened) => opened,
            Err(err) => {
                let reason = err.to_string();
                sink.send(send(&HostDeviceStream::Closed { reason })?)
                    .await?;
                return Ok(());
            }
        };
        if let Some(device) = ready {
            sink.send(send(&state(device))?).await?;
        }
        let mut due = Instant::now();
        loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                Ok(()) = resized.changed() => {
                    viewer.resize(cap.size(*resized.borrow_and_update()));
                }
                frame = next_frame(&mut viewer, &sink, due) => {
                    let Some(frame) = frame else { break };
                    due = Instant::now() + cap.frame_gap;
                    let frame = cap.frame(frame).await;
                    sink.send(send(&HostDeviceStream::Frame {
                        data: frame.data.to_string(),
                        width: frame.width,
                        height: frame.height,
                        timestamp: frame.timestamp,
                    })?)
                    .await?;
                }
            }
        }
        let reason = viewer.screen().ended();
        let reason = reason.unwrap_or_else(|| "the device's screen was closed".to_owned());
        sink.send(send(&HostDeviceStream::Closed { reason })?)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(requirement: Requirement, state: ToolState) -> ToolStatus {
        ToolStatus {
            requirement,
            state,
            fix: Some("Fix it"),
        }
    }

    #[test]
    fn a_kind_is_ready_once_all_it_needs_is() {
        let status = status_of(&[
            tool(
                Requirement::Xcode,
                ToolState::Failed("no licence".to_owned()),
            ),
            tool(Requirement::PlatformTools, ToolState::Ready),
            tool(Requirement::Emulator, ToolState::Missing),
        ]);
        let seen: Vec<_> = status.kinds.iter().map(|k| (k.kind, k.ready)).collect();
        assert_eq!(
            seen,
            [
                (HostDeviceKind::IosSimulator, false),
                (HostDeviceKind::AndroidEmulator, false),
                (HostDeviceKind::AndroidPhysical, true),
            ]
        );
        let xcode = &status.kinds[0].tools[0];
        assert_eq!(xcode.detail.as_deref(), Some("no licence"));
        assert_eq!(xcode.fix.as_deref(), Some("Fix it"));
    }

    #[test]
    fn a_remote_viewer_gets_less_than_a_local_one() {
        let phone = Caller::Device(ot_api::domain::DeviceId::new_v7());
        assert_eq!(ViewerCap::of(&Caller::Local), LOCAL_CAP);
        assert_eq!(ViewerCap::of(&phone), REMOTE_CAP);
        let size = |width, height| FrameSize { width, height };
        let asked = size(1500, 3000);
        assert_eq!(LOCAL_CAP.size(asked), asked);
        assert_eq!(REMOTE_CAP.size(asked), size(1280, 1280));
        assert_eq!(REMOTE_CAP.size(size(780, 1200)), size(780, 1200));
    }

    #[tokio::test]
    async fn a_frame_a_local_viewer_asked_for_is_made_smaller_for_a_remote_one() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::new(1000, 2560))
            .expect("encodes");
        let large = Frame {
            data: BASE64.encode(jpeg).into(),
            width: 1000,
            height: 2560,
            timestamp: 7.0,
        };
        assert_eq!(LOCAL_CAP.frame(large.clone()).await, large);
        let small = REMOTE_CAP.frame(large).await;
        assert_eq!((small.width, small.height), (500, 1280));
        assert!((small.timestamp - 7.0).abs() < f64::EPSILON);
        let picture = image::load_from_memory(&BASE64.decode(&*small.data).expect("base64"));
        let picture = picture.expect("a picture");
        assert_eq!((picture.width(), picture.height()), (500, 1280));
    }

    #[test]
    fn keys_go_by_their_dom_names() {
        assert_eq!(key("ArrowUp"), Ok(Key::Up));
        assert_eq!(key("a"), Ok(Key::Char('a')));
        assert!(key("F13").is_err());
        assert!(key("").is_err());
    }

    #[test]
    fn a_pngs_size_is_in_its_header() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x01\x86\0\0\x03\x4c\x08";
        assert_eq!(png_size(png), Some((390, 844)));
        assert_eq!(png_size(b"\xff\xd8\xff"), None);
        assert_eq!(png_size(&png[..18]), None);
    }
}
