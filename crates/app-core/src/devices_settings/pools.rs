//! Settings › Devices' Simlock pools (alpha, plan 01a2a1bd): the switch that turns them on
//! (`devices.simlockEnabled`, global, off by default), the pools whose devices `otd` leases, and the form
//! that adds one. Only a client on `otd`'s machine may change them; others see the list.
//!
//! A pool's agent token goes from the form to the effect. It is never kept in the model or in a view, and
//! no `Debug` prints it.

use std::fmt;

use ot_client::domain::SettingKey;
use ot_client::{HostDevicePool, HostDevicePoolState};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

use super::READ_ONLY_REASON;
use super::sources::message;

/// The key behind the switch.
pub(crate) const KEY: SettingKey = SettingKey::DevicesSimlockEnabled;

/// An agent token as typed. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct DevicePoolToken {
    pub secret: String,
}

impl fmt::Debug for DevicePoolToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DevicePoolToken(<hidden>)")
    }
}

/// What the user can do about pools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevicePoolsInput {
    /// The "Simlock device hosts" switch.
    EnabledChanged { on: bool },
    /// The form's gateway URL.
    UrlChanged { text: String },
    /// Add the pool at the form's URL, with this token.
    Add { token: DevicePoolToken },
    /// A row's Remove.
    Remove { url: String },
}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevicePoolsEvent {
    /// The switch and the pools were read, after a change of the switch too.
    Loaded {
        on: bool,
        pools: Vec<HostDevicePool>,
    },
    LoadFailed(ClientFailure),
    EnabledFailed(ClientFailure),
    Added {
        result: Result<HostDevicePool, ClientFailure>,
    },
    Removed {
        url: String,
        result: Result<(), ClientFailure>,
    },
}

/// A pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePoolRowView {
    /// What [`DevicePoolsInput::Remove`] takes.
    pub url: String,
    /// "simlock.example.com".
    pub name: String,
    /// What is leased from it and what it will not do, or why it cannot be reached.
    pub description: String,
    /// "Connected", "Connecting…", "Offline", "Off".
    pub status_label: String,
    pub status_tone: Tone,
    /// It is being removed.
    pub busy: bool,
}

/// The switch, the pools and the form, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePoolsView {
    pub switch_heading: String,
    pub switch_label: String,
    /// "Alpha", the mark beside the switch.
    pub switch_mark: String,
    pub switch_description: String,
    /// The list and the form are drawn only while it is on.
    pub on: bool,
    pub switch_enabled: bool,
    pub heading: String,
    pub description: String,
    pub rows: Vec<DevicePoolRowView>,
    pub empty_label: Option<String>,
    pub remove_label: String,
    /// The form's name under Add source.
    pub form_label: String,
    pub form_description: String,
    pub url_label: String,
    pub url_placeholder: String,
    /// What is in the URL field.
    pub url: String,
    pub token_label: String,
    pub token_placeholder: String,
    pub add_label: String,
    /// The pools can be changed.
    pub can_manage: bool,
    /// The URL field says something and nothing is on its way; the token field has to as well.
    pub can_add: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The section's model.
#[derive(Debug, Default)]
pub(super) struct DevicePools {
    /// The switch as last read.
    on: Option<bool>,
    /// The value being written, shown at once.
    writing: Option<bool>,
    pools: Vec<HostDevicePool>,
    loading: bool,
    url: String,
    adding: bool,
    removing: Vec<String>,
    error: Option<String>,
}

impl DevicePools {
    /// The connection went, and the answers to what was asked with it.
    pub(super) fn disconnected(&mut self) {
        self.writing = None;
        self.loading = false;
        self.adding = false;
        self.removing.clear();
    }

    pub(super) fn load(&mut self) -> Vec<Effect> {
        if self.writing.is_some() || std::mem::replace(&mut self.loading, true) {
            return Vec::new();
        }
        vec![Effect::LoadDevicePools]
    }

    /// A pool that is still being reached is asked about again: the daemon waits a few seconds for it
    /// before it answers, and gives up on its own.
    fn follow(&mut self) -> Vec<Effect> {
        let mut states = self.pools.iter().map(|pool| pool.state);
        if states.any(|state| state == HostDevicePoolState::Connecting) {
            self.load()
        } else {
            Vec::new()
        }
    }

    pub(super) fn input(&mut self, input: DevicePoolsInput, can_manage: bool) -> Vec<Effect> {
        if let DevicePoolsInput::UrlChanged { text } = input {
            self.url = text;
            return Vec::new();
        }
        if !can_manage {
            return Vec::new();
        }
        match input {
            DevicePoolsInput::UrlChanged { .. } => Vec::new(),
            DevicePoolsInput::EnabledChanged { on } => {
                if self.on.is_none_or(|now| now == on) || self.writing.is_some() {
                    return Vec::new();
                }
                self.writing = Some(on);
                self.error = None;
                vec![Effect::WriteSimlockEnabled { on }]
            }
            DevicePoolsInput::Add { token } => {
                let url = self.url.trim().to_owned();
                if self.on != Some(true) || url.is_empty() || token.secret.trim().is_empty() {
                    return Vec::new();
                }
                if std::mem::replace(&mut self.adding, true) {
                    return Vec::new();
                }
                self.error = None;
                vec![Effect::AddDevicePool { url, token }]
            }
            DevicePoolsInput::Remove { url } => {
                if self.removing.contains(&url) {
                    return Vec::new();
                }
                self.error = None;
                self.removing.push(url.clone());
                vec![Effect::RemoveDevicePool { url }]
            }
        }
    }

    pub(super) fn update(&mut self, event: DevicePoolsEvent) -> Vec<Effect> {
        match event {
            DevicePoolsEvent::Loaded { on, pools } => {
                self.loading = false;
                // An answer from before the switch was turned does not turn it back.
                if self.writing.is_some_and(|writing| writing != on) {
                    return Vec::new();
                }
                self.writing = None;
                self.on = Some(on);
                self.pools = pools;
                self.follow()
            }
            DevicePoolsEvent::LoadFailed(failure) => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            DevicePoolsEvent::EnabledFailed(failure) => {
                self.writing = None;
                self.error = Some(message(&failure));
                Vec::new()
            }
            DevicePoolsEvent::Added { result } => {
                self.adding = false;
                match result {
                    Ok(added) => {
                        self.url.clear();
                        self.pools.retain(|pool| pool.url != added.url);
                        self.pools.push(added);
                        self.follow()
                    }
                    Err(failure) => {
                        self.error = Some(message(&failure));
                        Vec::new()
                    }
                }
            }
            DevicePoolsEvent::Removed { url, result } => {
                self.removing.retain(|removing| *removing != url);
                match result {
                    Ok(()) => {
                        self.pools.retain(|pool| pool.url != url);
                        Vec::new()
                    }
                    Err(failure) => {
                        self.error = Some(message(&failure));
                        // It may be gone already, removed by another client.
                        self.load()
                    }
                }
            }
        }
    }

    fn row(&self, pool: &HostDevicePool) -> DevicePoolRowView {
        let (status_label, status_tone, said) = match pool.state {
            HostDevicePoolState::Off => ("Off", Tone::Neutral, String::new()),
            HostDevicePoolState::Connecting => ("Connecting…", Tone::Active, String::new()),
            HostDevicePoolState::Connected if pool.leased.is_empty() => {
                ("Connected", Tone::Success, "Nothing leased.".to_owned())
            }
            HostDevicePoolState::Connected => {
                let leased = format!("Leased: {}.", pool.leased.join(", "));
                ("Connected", Tone::Success, leased)
            }
            HostDevicePoolState::Offline => {
                let problem = pool.problem.clone().unwrap_or_default();
                ("Offline", Tone::Danger, problem)
            }
        };
        let description = match &pool.note {
            Some(note) if said.is_empty() => note.clone(),
            Some(note) => format!("{said} {note}"),
            None => said,
        };
        DevicePoolRowView {
            url: pool.url.clone(),
            name: pool.name.clone(),
            description,
            status_label: status_label.to_owned(),
            status_tone,
            busy: self.removing.contains(&pool.url),
        }
    }

    pub(super) fn view(&self, online: bool, read_only: bool) -> DevicePoolsView {
        let disabled_reason = if read_only {
            Some(READ_ONLY_REASON)
        } else if online {
            None
        } else {
            Some(OFFLINE_REASON)
        };
        let can_manage = disabled_reason.is_none();
        let on = self.writing.or(self.on).unwrap_or(false);
        let written = !self.url.trim().is_empty();
        DevicePoolsView {
            switch_heading: "Device pools".to_owned(),
            switch_label: "Simlock device hosts".to_owned(),
            switch_mark: "Alpha".to_owned(),
            switch_description: "Lease simulators and emulators from a pool that runs Callstack's \
                Simlock 0.9.0 or later. Turned off, nothing is asked of a pool, and what is leased \
                runs out there within 15 minutes."
                .to_owned(),
            on,
            switch_enabled: can_manage && self.on.is_some() && self.writing.is_none(),
            heading: "Simlock pools".to_owned(),
            description:
                "A device is leased when you open it, and wiped when you return it to the \
                pool. Closing its tab keeps the lease."
                    .to_owned(),
            rows: self.pools.iter().map(|pool| self.row(pool)).collect(),
            empty_label: self.pools.is_empty().then(|| "No pools yet".to_owned()),
            remove_label: "Remove".to_owned(),
            form_label: "Simlock pool".to_owned(),
            form_description:
                "The gateway's HTTPS address, and an agent token made there with simlock \
                --gateway token create --role agent. Give each computer that runs OpenThrottle its \
                own token. A token is like shell access to the pool's workers: it is kept in this \
                computer's secret store, sent only to the gateway, and never given to an agent."
                    .to_owned(),
            url_label: "Gateway URL".to_owned(),
            url_placeholder: "https://simlock.example.com".to_owned(),
            url: self.url.clone(),
            token_label: "Agent token".to_owned(),
            token_placeholder: "Agent token".to_owned(),
            add_label: if self.adding { "Adding…" } else { "Add" }.to_owned(),
            can_manage,
            can_add: can_manage && self.on == Some(true) && written && !self.adding,
            disabled_reason: disabled_reason.map(str::to_owned),
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    const URL: &str = "https://pool.example.com";

    fn pool(state: HostDevicePoolState) -> HostDevicePool {
        HostDevicePool {
            url: URL.to_owned(),
            name: "pool.example.com".to_owned(),
            state,
            problem: None,
            note: None,
            leased: Vec::new(),
        }
    }

    fn loaded(on: bool, pools: Vec<HostDevicePool>) -> DevicePoolsEvent {
        DevicePoolsEvent::Loaded { on, pools }
    }

    fn token(secret: &str) -> DevicePoolToken {
        DevicePoolToken {
            secret: secret.to_owned(),
        }
    }

    fn refused() -> ClientFailure {
        ClientFailure::new(FailureKind::Invalid, "no")
    }

    #[test]
    fn the_switch_is_off_until_turned_on_and_a_refusal_puts_it_back() {
        let mut model = DevicePools::default();
        let turn = || DevicePoolsInput::EnabledChanged { on: true };
        assert!(model.input(turn(), true).is_empty(), "not read yet");
        assert_eq!(model.load(), [Effect::LoadDevicePools]);
        model.update(loaded(false, Vec::new()));
        let view = model.view(true, false);
        assert!(!view.on && view.switch_enabled);

        assert!(model.input(turn(), false).is_empty(), "a paired phone");
        assert!(model.view(true, true).disabled_reason.is_some());
        let write = [Effect::WriteSimlockEnabled { on: true }];
        assert_eq!(model.input(turn(), true), write);
        let view = model.view(true, false);
        assert!(view.on && !view.switch_enabled);
        model.update(loaded(false, Vec::new()));
        assert!(model.view(true, false).on, "read before it was written");
        model.update(DevicePoolsEvent::EnabledFailed(refused()));
        let view = model.view(true, false);
        assert_eq!((view.on, view.error.as_deref()), (false, Some("no")));
    }

    #[test]
    fn a_pool_is_added_with_its_token_which_no_view_or_log_has() {
        let mut model = DevicePools::default();
        model.update(loaded(true, Vec::new()));
        let add = |secret| DevicePoolsInput::Add {
            token: token(secret),
        };
        assert!(model.input(add("slk_secret"), true).is_empty(), "no URL");
        let text = format!(" {URL} ");
        model.input(DevicePoolsInput::UrlChanged { text }, true);
        assert!(model.view(true, false).can_add);
        assert!(model.input(add(" "), true).is_empty(), "no token");
        assert!(model.input(add("slk_secret"), false).is_empty());

        let effects = model.input(add("slk_secret"), true);
        let effect = Effect::AddDevicePool {
            url: URL.to_owned(),
            token: token("slk_secret"),
        };
        assert_eq!(effects, [effect]);
        for shown in [
            format!("{effects:?}"),
            format!("{:?}", add("slk_secret")),
            format!("{model:?}"),
            format!("{:?}", model.view(true, false)),
        ] {
            assert!(!shown.contains("slk_secret"), "{shown}");
        }

        // A refusal keeps the address, and the token has to be typed again.
        let result = Err(refused());
        model.update(DevicePoolsEvent::Added { result });
        let view = model.view(true, false);
        assert_eq!(view.url, format!(" {URL} "));
        assert_eq!(view.error.as_deref(), Some("no"));

        model.input(add("slk_secret"), true);
        let result = Ok(pool(HostDevicePoolState::Connecting));
        let effects = model.update(DevicePoolsEvent::Added { result });
        assert_eq!(effects, [Effect::LoadDevicePools], "to see it connect");
        let view = model.view(true, false);
        assert_eq!((view.url.as_str(), view.error), ("", None));
        assert_eq!(view.rows[0].status_label, "Connecting…");
    }

    #[test]
    fn a_row_says_what_is_leased_and_is_removed() {
        let mut model = DevicePools::default();
        let mut connected = pool(HostDevicePoolState::Connected);
        connected.leased = vec!["iPhone 17 Pro".to_owned()];
        connected.note = Some("Its screens are off.".to_owned());
        assert!(model.update(loaded(true, vec![connected])).is_empty());
        let row = &model.view(true, false).rows[0];
        assert_eq!(
            row.description,
            "Leased: iPhone 17 Pro. Its screens are off."
        );

        let url = || URL.to_owned();
        let remove = || DevicePoolsInput::Remove { url: url() };
        assert_eq!(
            model.input(remove(), true),
            [Effect::RemoveDevicePool { url: url() }]
        );
        assert!(model.view(true, false).rows[0].busy);
        assert!(model.input(remove(), true).is_empty());
        model.update(DevicePoolsEvent::Removed {
            url: url(),
            result: Ok(()),
        });
        let view = model.view(true, false);
        assert!(view.rows.is_empty() && view.empty_label.is_some());
    }
}
