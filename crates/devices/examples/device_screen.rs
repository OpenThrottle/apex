//! Try a device's screen and input by hand (docs/devices.md):
//!
//! ```bash
//! cargo run --example device_screen                     # list the devices
//! cargo run --example device_screen -- <id> <step>...
//! ```
//!
//! The device has to run. Steps, in order: `shot:<file.jpg>` saves the newest frame,
//! `png:<file.png>` takes a full-size screenshot, `size:<w>x<h>`,
//! `fps:<seconds>`, `wait:<ms>`, `tap:<x>,<y>`, `drag:<x>,<y>,<x>,<y>`, `scroll:<x>,<y>,<dx>,<dy>`,
//! `text:<text>`, `key:<name>` (as `Key` spells it, or `cmd+a`), `button:<name>` (as `Button` spells it),
//! `rotate:<left|right>`, `fold:<yes|no>`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use ot_devices::{
    Access, Button, Change, DeviceHost, Frame, FrameSize, HostDeviceId, Input, Key, Modifiers,
    Rotation, SIMULATOR_HELPER_ARG, Screen, Setting, TouchPhase, simulator_helper,
};

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 2 && args[0] == SIMULATOR_HELPER_ARG {
        simulator_helper(&args[1]);
        return Ok(());
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let host = DeviceHost::system();
            if args.is_empty() {
                for device in host.list().await.devices {
                    println!("{}  {} ({:?})", device.id, device.name, device.state);
                }
                return Ok(());
            }
            let id: HostDeviceId = args.remove(0).parse()?;
            let begun = Instant::now();
            let screen = host.open(&id).await?;
            println!("opened in {:?}", begun.elapsed());
            play(&host, &id, &screen, &args).await
        })
}

async fn play(
    host: &DeviceHost,
    id: &HostDeviceId,
    screen: &Arc<Screen>,
    steps: &[String],
) -> Result<(), Failure> {
    /// The newest frame, and how many there were.
    type Seen = Arc<Mutex<(Option<Frame>, u32)>>;
    let seen = Seen::default();
    let see = |seen: &Seen| seen.lock().map(|seen| seen.clone()).unwrap_or_default();
    let watch = |size: FrameSize| -> Result<_, Failure> {
        let (mut viewer, seen) = (screen.watch(size)?, Arc::clone(&seen));
        Ok(tokio::spawn(async move {
            while let Some(frame) = viewer.frame().await {
                if let Ok(mut seen) = seen.lock() {
                    *seen = (Some(frame), seen.1 + 1);
                }
            }
        }))
    };
    let mut watching = watch(FrameSize {
        width: 1000,
        height: 1000,
    })?;
    for step in steps {
        let (what, with) = step.split_once(':').unwrap_or((step, ""));
        let numbers: Vec<f64> = with
            .split([',', 'x'])
            .filter_map(|n| n.parse().ok())
            .collect();
        let input = match (what, &numbers[..]) {
            ("wait", _) => {
                tokio::time::sleep(Duration::from_millis(with.parse()?)).await;
                continue;
            }
            ("fps", _) => {
                let (before, seconds) = (see(&seen).1, with.parse::<u32>()?);
                tokio::time::sleep(Duration::from_secs(seconds.into())).await;
                println!("{} frames a second", (see(&seen).1 - before) / seconds);
                continue;
            }
            ("size", _) => {
                let (width, height) = with.split_once('x').ok_or("size:<w>x<h>")?;
                let size = FrameSize {
                    width: width.parse()?,
                    height: height.parse()?,
                };
                watching.abort();
                watching = watch(size)?;
                continue;
            }
            ("shot", _) => {
                let (frame, count) = see(&seen);
                let frame = frame.ok_or("no frame yet")?;
                let jpeg = base64::engine::general_purpose::STANDARD.decode(&*frame.data)?;
                println!(
                    "{with}: {} x {}, {} bytes, frame {count}",
                    frame.width,
                    frame.height,
                    jpeg.len()
                );
                std::fs::write(with, jpeg)?;
                continue;
            }
            ("png", _) => {
                let begun = Instant::now();
                let png = host.screenshot(id).await?;
                println!("{with}: {} bytes, {:?}", png.len(), begun.elapsed());
                std::fs::write(with, png)?;
                continue;
            }
            ("drag", &[x, y, to_x, to_y]) => {
                let touch = |phase, x, y| Input::Touch { phase, x, y };
                screen.send(&touch(TouchPhase::Down, x, y)).await?;
                for step in 1..=10 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let part = f64::from(step) / 10.0;
                    let (x, y) = (x + (to_x - x) * part, y + (to_y - y) * part);
                    screen.send(&touch(TouchPhase::Move, x, y)).await?;
                }
                touch(TouchPhase::Up, to_x, to_y)
            }
            ("tap", &[x, y]) => Input::Tap { x, y },
            ("scroll", &[x, y, dx, dy]) => Input::Scroll { x, y, dx, dy },
            ("text", _) => Input::Text(with.to_owned()),
            ("button", _) => Input::Button(
                Button::ALL
                    .into_iter()
                    .find(|button| format!("{button:?}") == with)
                    .ok_or("no such button")?,
            ),
            ("key", _) => key(with)?,
            ("rotate", _) => Input::Rotate(match with {
                "left" => Rotation::Left,
                "right" => Rotation::Right,
                _ => return Err("rotate:<left|right>".into()),
            }),
            ("controls", _) => {
                let begun = Instant::now();
                println!("{:#?} in {:?}", host.controls(id).await?, begun.elapsed());
                continue;
            }
            ("inspect", _) => {
                let begun = Instant::now();
                let read = host.inspect(id).await?;
                println!("{:?} {} x {}", read.app, read.width, read.height);
                for element in &read.elements {
                    println!("{element:?}");
                }
                println!("{} in {:?}", read.elements.len(), begun.elapsed());
                continue;
            }
            ("change", _) => {
                let begun = Instant::now();
                match host.change(id, &change(with)?).await {
                    Ok(()) => println!("{step}: {:?}", begun.elapsed()),
                    Err(err) => println!("{step}: {err}"),
                }
                continue;
            }
            ("fold", _) => {
                host.fold(id, with == "yes").await?;
                continue;
            }
            _ => return Err(format!("what is {step:?}?").into()),
        };
        let begun = Instant::now();
        match screen.send(&input).await {
            Ok(()) => println!("{step}: {:?}", begun.elapsed()),
            Err(err) => println!("{step}: {err}"),
        }
    }
    Ok(())
}

/// `DarkMode=on`, `TextSize=1.3`, `at=37.3/-122`, `nowhere`, `Grant=<app>/<permission>` or
/// `push=<app>/<payload>`.
fn change(text: &str) -> Result<Change, Failure> {
    const SETTINGS: [Setting; 10] = [
        Setting::DarkMode,
        Setting::TextSize,
        Setting::IncreaseContrast,
        Setting::LayoutBounds,
        Setting::ShowTouches,
        Setting::VoiceOver,
        Setting::Orientation,
        Setting::Wifi,
        Setting::MobileData,
        Setting::AirplaneMode,
    ];
    let (name, value) = text.split_once('=').unwrap_or((text, ""));
    let (first, second) = value.split_once('/').unwrap_or((value, ""));
    let permission = |access| Change::Permission {
        app: first.to_owned(),
        permission: second.to_owned(),
        access,
    };
    Ok(match name {
        "at" => Change::Location {
            latitude: first.parse()?,
            longitude: second.parse()?,
        },
        "nowhere" => Change::ClearLocation,
        "Grant" => permission(Access::Grant),
        "Revoke" => permission(Access::Revoke),
        "Reset" => permission(Access::Reset),
        "push" => Change::Push {
            app: first.to_owned(),
            payload: second.to_owned(),
        },
        _ => {
            let setting = SETTINGS
                .into_iter()
                .find(|setting| format!("{setting:?}") == name)
                .ok_or("no such setting")?;
            match value {
                "on" | "off" => Change::Switch {
                    setting,
                    on: value == "on",
                },
                _ => Change::Choose {
                    setting,
                    choice: value.to_owned(),
                },
            }
        }
    })
}

fn key(name: &str) -> Result<Input, Failure> {
    const KEYS: [Key; 13] = [
        Key::Enter,
        Key::Backspace,
        Key::Delete,
        Key::Tab,
        Key::Escape,
        Key::Up,
        Key::Down,
        Key::Left,
        Key::Right,
        Key::Home,
        Key::End,
        Key::PageUp,
        Key::PageDown,
    ];
    let (name, meta) = name
        .strip_prefix("cmd+")
        .map_or((name, false), |name| (name, true));
    let mut letters = name.chars();
    let key = match (letters.next(), letters.next()) {
        (Some(letter), None) => Key::Char(letter),
        _ => KEYS
            .into_iter()
            .find(|key| format!("{key:?}") == name)
            .ok_or("no such key")?,
    };
    Ok(Input::Key {
        key,
        modifiers: Modifiers {
            meta,
            ..Modifiers::default()
        },
    })
}
