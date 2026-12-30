//! Project actions: named shell commands saved per repository, later run in a terminal from the
//! app. A repository holds at most [`MAX_ACTIONS_PER_REPOSITORY`]; each may carry a keyboard
//! shortcut, an [`ActionShortcut`].
//!
//! Besides the user's own there are shared ones (plan 01a2bf50), read live from the repository's
//! `.openthrottle/project.json`: a [`ProjectAction`] whose [`shared`](ProjectAction::shared) is set.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Patch, ProjectActionId, RepositoryId, UnixMillis};

/// The most actions one repository may hold.
pub const MAX_ACTIONS_PER_REPOSITORY: usize = 50;

/// The longest an action's name may be, in characters.
pub const ACTION_NAME_MAX: usize = 80;

/// The namespace of the ids [`ProjectActionId::shared`] derives. Changing it changes them all.
const SHARED_ACTION_NAMESPACE: Uuid = Uuid::from_u128(0x01a2_bf51_518f_72f6_88f3_e90f_9309_6de1);

impl ProjectActionId {
    /// The id of the action `name` that `repository` shares: a UUIDv5 of the two, so it is the same
    /// on every read with nothing stored. The name's ASCII case does not count.
    #[must_use]
    pub fn shared(repository: RepositoryId, name: &str) -> Self {
        let key = format!("{repository}:{}", name.to_ascii_lowercase());
        Self::from(Uuid::new_v5(&SHARED_ACTION_NAMESPACE, key.as_bytes()))
    }

    /// Whether it is a shared action's id; the user's own actions have UUIDv7 ids.
    #[must_use]
    pub fn is_shared(&self) -> bool {
        self.as_uuid().get_version_num() == 5
    }
}

/// Whether the user approved a shared action as the file has it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedActionApproval {
    /// Never approved, or the approval was revoked.
    Unapproved,
    /// Something other than its name changed since the user approved it.
    Changed,
    /// Approved exactly as it is: the only state it runs in.
    Approved,
}

/// What sets a shared action apart from the user's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedActionInfo {
    /// Identifies what would be approved: everything but the name. Approving sends it back.
    pub hash: String,
    pub approval: SharedActionApproval,
    /// The user does not want to see it outside the settings.
    pub hidden: bool,
}

/// A shell command of one repository: the user's own, saved, or a shared one from the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAction {
    pub id: ProjectActionId,
    pub repository_id: RepositoryId,
    /// Trimmed, 1 to [`ACTION_NAME_MAX`] characters, unique in its repository ignoring case.
    pub name: String,
    /// The shell command, not blank. Kept as typed (it may span lines).
    pub command: String,
    /// The chord that runs it, unique in its repository.
    #[serde(default)]
    pub shortcut: Option<ActionShortcut>,
    /// Run it in the thread's worktree when the thread settles.
    #[serde(default)]
    pub run_on_settle: bool,
    /// Stop its terminals when the thread that started them settles.
    #[serde(default)]
    pub stop_on_settle: bool,
    /// Where what it starts is served: http or https.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Open `preview_url` by itself once it answers; means nothing without one.
    #[serde(default)]
    pub open_preview: bool,
    /// Set for a shared action, `None` for the user's own.
    #[serde(default)]
    pub shared: Option<SharedActionInfo>,
    /// Ascending within a repository; unique there. The shared ones follow the user's own.
    pub sort_order: i64,
    /// Zero for a shared action, as is `updated_at`: the file does not say.
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// What a caller supplies to add an action; it goes after the repository's last one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProjectAction {
    pub repository_id: RepositoryId,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub shortcut: Option<ActionShortcut>,
    /// Run it in the thread's worktree when the thread settles.
    #[serde(default)]
    pub run_on_settle: bool,
    /// Stop its terminals when the thread that started them settles.
    #[serde(default)]
    pub stop_on_settle: bool,
    /// Where what it starts is served: http or https.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Open `preview_url` by itself once it answers; means nothing without one.
    #[serde(default)]
    pub open_preview: bool,
}

/// A partial update of an action: what is absent stays.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `Clear` removes the shortcut.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub shortcut: Patch<ActionShortcut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_on_settle: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_on_settle: Option<bool>,
    /// `Clear` removes the URL.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub preview_url: Patch<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_preview: Option<bool>,
}

/// A command the repository already defines that could be saved as an action, offered in the
/// actions editor. Nothing stores it: adding one saves a plain [`NewProjectAction`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionSuggestion {
    /// What the action would be called, for a script its name.
    pub name: String,
    /// The shell command it would run, for a script `<package manager> run <script>`.
    pub command: String,
    /// The file it was read from.
    pub source: ActionSuggestionSource,
}

/// Where an [`ActionSuggestion`] came from. Only `package.json` is read today; the variant lets
/// `Cargo.toml` aliases, a `Makefile` or a `justfile` join later without changing the RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionSuggestionSource {
    /// A script of the root `package.json`.
    PackageJson,
}

/// An action's name or command that cannot be saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ActionFieldError {
    #[error("an action needs a name")]
    NameBlank,
    #[error("an action name is at most {ACTION_NAME_MAX} characters")]
    NameTooLong,
    #[error("an action needs a command")]
    CommandBlank,
    #[error("a preview URL must start with http:// or https:// and name a host")]
    PreviewUrl,
}

/// An action name, trimmed: 1 to [`ACTION_NAME_MAX`] characters.
pub fn clean_action_name(name: &str) -> Result<&str, ActionFieldError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ActionFieldError::NameBlank);
    }
    if name.chars().count() > ACTION_NAME_MAX {
        return Err(ActionFieldError::NameTooLong);
    }
    Ok(name)
}

/// An action command: not blank. Returned as given, so a multi-line script keeps its shape.
pub fn clean_action_command(command: &str) -> Result<&str, ActionFieldError> {
    if command.trim().is_empty() {
        return Err(ActionFieldError::CommandBlank);
    }
    Ok(command)
}

/// An action's preview URL, trimmed: http or https only, with a host and without whitespace. It is
/// opened in the user's signed-in browser, so no other scheme is taken.
pub fn clean_preview_url(url: &str) -> Result<&str, ActionFieldError> {
    let url = url.trim();
    let bad = ActionFieldError::PreviewUrl;
    let (scheme, rest) = url.split_once("://").ok_or(bad)?;
    if !["http", "https"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad);
    }
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() || host.starts_with(':') {
        return Err(bad);
    }
    Ok(url)
}

/// A chord that cannot be an action's shortcut.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ShortcutError {
    #[error("a shortcut cannot be empty")]
    Empty,
    #[error("unknown key or modifier {0:?} in a shortcut")]
    Unknown(String),
    #[error("a shortcut names {0} twice")]
    Duplicate(&'static str),
    #[error("a shortcut needs exactly one key")]
    KeyCount,
    #[error("a shortcut must include ⌘ (Ctrl off macOS)")]
    NeedsCommand,
    #[error("a shortcut must include at least one of ⌥, ⇧ or ⌃ besides ⌘")]
    NeedsSecondModifier,
    #[error("{0} is reserved by the app or the system")]
    Reserved(String),
    /// A chord the app itself answers ([`APP_SHORTCUTS`]), with what it does.
    #[error("the app uses {0}: it {1}")]
    UsedByApp(String, &'static str),
}

/// Chords the app's own keys answer, in canonical form, with what each does: refused for an action
/// with a message that says so (plan 01a29ab9). They are in [`RESERVED_SHORTCUTS`] too.
pub const APP_SHORTCUTS: &[(&str, &str)] = &[
    ("cmd+alt+e", "maximizes the split view's beside pane"),
    ("cmd+alt+o", "focuses the split view's other pane"),
    ("cmd+alt+a", "opens the theme picker"),
    ("cmd+alt+shift+a", "changes the appearance"),
];

/// Chords the app's menus, text fields and the system already use, in canonical form. A chord here
/// cannot be assigned to an action. The bare ⌘ ones are also refused for lacking a second
/// modifier; they are listed so the refusal says "reserved". Sources: `ui::shortcuts` (⌘B, ⌘I, ⌘J, ⌘F),
/// the commander (⌘K), `applications/app/src/menu.rs` and `native/apple/App` (text size, back and
/// forward, new, dictation), the standard Window and Edit menus, and macOS's own.
pub const RESERVED_SHORTCUTS: &[&str] = &[
    // The app's accelerators.
    "cmd+b",
    "cmd+i",
    "cmd+j",
    "cmd+f",
    "cmd+k",
    "cmd+n",
    "cmd+equal",
    "cmd+shift+equal",
    "cmd+minus",
    "cmd+0",
    "cmd+bracketleft",
    "cmd+bracketright",
    // The terminal panel's previous and next tab (plan 74423800).
    "cmd+shift+bracketleft",
    "cmd+shift+bracketright",
    "cmd+left",
    "cmd+right",
    "cmd+shift+m",
    // Steer the oldest queued message and edit the latest (plan 01a29437).
    "cmd+shift+s",
    "cmd+shift+e",
    // The window's tabs (plan 01a2785b) and Close Window.
    "cmd+t",
    "cmd+shift+t",
    "cmd+shift+w",
    "cmd+alt+left",
    "cmd+alt+right",
    // The split view: maximize the beside pane, focus the other pane (plan 01a29ab9).
    "cmd+alt+e",
    "cmd+alt+o",
    // Change theme and Change appearance (plan 01a2c5ba).
    "cmd+alt+a",
    "cmd+alt+shift+a",
    // The Window and Edit menus.
    "cmd+q",
    "cmd+w",
    "cmd+h",
    "cmd+m",
    "cmd+a",
    "cmd+c",
    "cmd+v",
    "cmd+x",
    "cmd+z",
    "cmd+shift+z",
    "cmd+alt+h",
    "cmd+ctrl+f",
    // macOS: log out, screenshots, force quit, app switching.
    "cmd+shift+q",
    "cmd+shift+3",
    "cmd+shift+4",
    "cmd+shift+5",
    "cmd+alt+escape",
    "cmd+tab",
    "cmd+space",
];

/// Named keys besides letters, digits and F1 to F20.
const NAMED_KEYS: &[&str] = &[
    "space",
    "enter",
    "tab",
    "up",
    "down",
    "left",
    "right",
    "minus",
    "equal",
    "comma",
    "period",
    "slash",
    "semicolon",
    "quote",
    "backslash",
    "bracketleft",
    "bracketright",
    "backquote",
    "escape",
];

/// A keyboard chord that runs an action: ⌘ (Ctrl off macOS) plus at least one of ⌥ ⇧ ⌃, plus a key.
///
/// Its text form is canonical and what the store keeps: modifiers in the order `cmd`, `ctrl`,
/// `alt`, `shift`, then the key, lower case, joined by `+` (for example `cmd+alt+r` or
/// `cmd+shift+f5`). Parsing accepts the aliases `command`, `option`/`opt` and `control`, in any
/// order and case, and prints the canonical form.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionShortcut {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: String,
}

impl ActionShortcut {
    /// Whether the chord carries ⌃.
    #[must_use]
    pub const fn ctrl(&self) -> bool {
        self.ctrl
    }

    /// Whether the chord carries ⌥.
    #[must_use]
    pub const fn alt(&self) -> bool {
        self.alt
    }

    /// Whether the chord carries ⇧.
    #[must_use]
    pub const fn shift(&self) -> bool {
        self.shift
    }

    /// The key: a letter or digit, `f1` to `f20`, or a name such as `space` or `bracketleft`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Read a stored value: the syntax is checked but the modifier and reserved rules are not, so
    /// a chord saved before the reserved list grew still lists.
    pub fn from_stored(text: &str) -> Result<Self, ShortcutError> {
        let (cmd, shortcut) = Self::parse_parts(text)?;
        if !cmd {
            return Err(ShortcutError::NeedsCommand);
        }
        Ok(shortcut)
    }

    fn parse_parts(text: &str) -> Result<(bool, Self), ShortcutError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ShortcutError::Empty);
        }
        let (mut cmd, mut ctrl, mut alt, mut shift) = (false, false, false, false);
        let mut key: Option<String> = None;
        for part in text.split('+') {
            let part = part.trim().to_ascii_lowercase();
            let (flag, label) = match part.as_str() {
                "cmd" | "command" => (&mut cmd, "cmd"),
                "ctrl" | "control" => (&mut ctrl, "ctrl"),
                "alt" | "option" | "opt" => (&mut alt, "alt"),
                "shift" => (&mut shift, "shift"),
                _ => {
                    if !is_key(&part) {
                        return Err(ShortcutError::Unknown(part));
                    }
                    if key.replace(part).is_some() {
                        return Err(ShortcutError::KeyCount);
                    }
                    continue;
                }
            };
            if std::mem::replace(flag, true) {
                return Err(ShortcutError::Duplicate(label));
            }
        }
        let key = key.ok_or(ShortcutError::KeyCount)?;
        Ok((
            cmd,
            Self {
                ctrl,
                alt,
                shift,
                key,
            },
        ))
    }

    /// Whether the app or the system already uses this chord ([`RESERVED_SHORTCUTS`]).
    #[must_use]
    pub fn is_reserved(&self) -> bool {
        let text = self.to_string();
        RESERVED_SHORTCUTS.contains(&text.as_str())
    }
}

fn is_key(part: &str) -> bool {
    let mut chars = part.chars();
    if let (Some(first), None) = (chars.next(), chars.next()) {
        return first.is_ascii_lowercase() || first.is_ascii_digit();
    }
    if let Some(number) = part.strip_prefix('f') {
        // Digits only, no leading zero ("f05" is not canonical), 1 to 20.
        if !number.starts_with('0') && number.chars().all(|c| c.is_ascii_digit()) {
            return number.parse::<u8>().is_ok_and(|n| (1..=20).contains(&n));
        }
    }
    NAMED_KEYS.contains(&part)
}

impl FromStr for ActionShortcut {
    type Err = ShortcutError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (cmd, shortcut) = Self::parse_parts(text)?;
        // Reserved first: "cmd+b" is more helpfully "reserved" than "needs a second modifier".
        if cmd && shortcut.is_reserved() {
            let text = shortcut.to_string();
            if let Some((_, what)) = APP_SHORTCUTS.iter().find(|(chord, _)| *chord == text) {
                return Err(ShortcutError::UsedByApp(text, what));
            }
            return Err(ShortcutError::Reserved(text));
        }
        if !cmd {
            return Err(ShortcutError::NeedsCommand);
        }
        if !(shortcut.ctrl || shortcut.alt || shortcut.shift) {
            return Err(ShortcutError::NeedsSecondModifier);
        }
        Ok(shortcut)
    }
}

impl fmt::Display for ActionShortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cmd")?;
        if self.ctrl {
            f.write_str("+ctrl")?;
        }
        if self.alt {
            f.write_str("+alt")?;
        }
        if self.shift {
            f.write_str("+shift")?;
        }
        write!(f, "+{}", self.key)
    }
}

impl Serialize for ActionShortcut {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ActionShortcut {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_actions_id_is_fixed_by_its_repository_and_name() -> Result<(), crate::IdParseError>
    {
        let repository: RepositoryId = "01a2bf50-be78-7234-83f4-9169db7557ec".parse()?;
        let id = ProjectActionId::shared(repository, "Dev");
        // Written out: an id that moved would orphan what clients and terminals hold.
        assert_eq!(id.to_string(), "59041278-00c1-54c4-ab4d-3420e3322dc1");
        assert_eq!(id, ProjectActionId::shared(repository, "dEV"));
        assert_ne!(id, ProjectActionId::shared(repository, "Dev 2"));
        assert_ne!(id, ProjectActionId::shared(RepositoryId::new_v7(), "Dev"));
        assert!(id.is_shared() && !ProjectActionId::new_v7().is_shared());
        Ok(())
    }

    #[test]
    fn a_chord_round_trips_in_canonical_form() -> Result<(), ShortcutError> {
        for (input, canonical) in [
            ("cmd+alt+r", "cmd+alt+r"),
            ("Option+Command+R", "cmd+alt+r"),
            ("shift+cmd+ctrl+alt+f5", "cmd+ctrl+alt+shift+f5"),
            ("cmd+ctrl+shift+bracketleft", "cmd+ctrl+shift+bracketleft"),
            ("cmd+ctrl+1", "cmd+ctrl+1"),
        ] {
            let shortcut: ActionShortcut = input.parse()?;
            assert_eq!(shortcut.to_string(), canonical);
            assert_eq!(canonical.parse::<ActionShortcut>()?, shortcut);
        }
        Ok(())
    }

    #[test]
    fn a_chord_needs_command_and_one_more_modifier() {
        assert_eq!(
            "alt+r".parse::<ActionShortcut>(),
            Err(ShortcutError::NeedsCommand)
        );
        assert_eq!(
            "cmd+r".parse::<ActionShortcut>(),
            Err(ShortcutError::NeedsSecondModifier)
        );
        assert_eq!(
            "cmd+alt".parse::<ActionShortcut>(),
            Err(ShortcutError::KeyCount)
        );
        assert_eq!(
            "cmd+alt+r+t".parse::<ActionShortcut>(),
            Err(ShortcutError::KeyCount)
        );
        assert_eq!(
            "cmd+cmd+r".parse::<ActionShortcut>(),
            Err(ShortcutError::Duplicate("cmd"))
        );
        assert_eq!("".parse::<ActionShortcut>(), Err(ShortcutError::Empty));
        assert!(matches!(
            "cmd+alt+f21".parse::<ActionShortcut>(),
            Err(ShortcutError::Unknown(_))
        ));
        assert!(matches!(
            "cmd+alt+f05".parse::<ActionShortcut>(),
            Err(ShortcutError::Unknown(_))
        ));
        assert!(matches!(
            "cmd+alt+ß".parse::<ActionShortcut>(),
            Err(ShortcutError::Unknown(_))
        ));
    }

    #[test]
    fn reserved_chords_are_refused() {
        for reserved in [
            "cmd+b",
            "cmd+i",
            "cmd+j",
            "cmd+f",
            "cmd+k",
            "cmd+shift+m",
            "cmd+alt+h",
            "cmd+shift+bracketleft",
            "cmd+shift+bracketright",
        ] {
            assert!(
                matches!(
                    reserved.parse::<ActionShortcut>(),
                    Err(ShortcutError::Reserved(_))
                ),
                "{reserved}"
            );
        }
        assert!("cmd+alt+b".parse::<ActionShortcut>().is_ok());
    }

    #[test]
    fn the_maximize_chord_is_refused_saying_the_app_uses_it() {
        let refused = "cmd+option+e".parse::<ActionShortcut>();
        assert_eq!(
            refused,
            Err(ShortcutError::UsedByApp(
                "cmd+alt+e".to_owned(),
                "maximizes the split view's beside pane"
            ))
        );
        assert_eq!(
            refused.map_err(|e| e.to_string()),
            Err("the app uses cmd+alt+e: it maximizes the split view's beside pane".to_owned())
        );
        for (chord, _) in APP_SHORTCUTS {
            assert!(RESERVED_SHORTCUTS.contains(chord), "{chord}");
        }
    }

    #[test]
    fn an_action_cannot_take_the_theme_chords() {
        for (chord, what) in [
            ("option+cmd+a", "opens the theme picker"),
            ("shift+option+cmd+a", "changes the appearance"),
        ] {
            let refused = chord.parse::<ActionShortcut>();
            assert!(
                matches!(refused, Err(ShortcutError::UsedByApp(_, why)) if why == what),
                "{chord}: {refused:?}"
            );
        }
    }

    #[test]
    fn every_reserved_chord_is_canonical() {
        for reserved in RESERVED_SHORTCUTS {
            let (_, shortcut) = ActionShortcut::parse_parts(reserved).unwrap_or_else(|err| {
                panic!("{reserved}: {err}");
            });
            assert_eq!(&shortcut.to_string(), reserved);
        }
    }

    #[test]
    fn a_tab_switching_chord_is_refused_but_one_saved_before_still_reads()
    -> Result<(), ShortcutError> {
        assert_eq!(
            "cmd+shift+bracketright".parse::<ActionShortcut>(),
            Err(ShortcutError::Reserved("cmd+shift+bracketright".to_owned()))
        );
        assert_eq!(
            ShortcutError::Reserved("cmd+shift+bracketright".to_owned()).to_string(),
            "cmd+shift+bracketright is reserved by the app or the system"
        );
        // An action saved with it before the chord was reserved keeps it until it is edited.
        assert_eq!(
            ActionShortcut::from_stored("cmd+shift+bracketright")?.to_string(),
            "cmd+shift+bracketright"
        );
        Ok(())
    }

    #[test]
    fn a_stored_chord_skips_the_rules_that_can_change() -> Result<(), ShortcutError> {
        assert_eq!(ActionShortcut::from_stored("cmd+b")?.to_string(), "cmd+b");
        assert_eq!(
            ActionShortcut::from_stored("alt+b"),
            Err(ShortcutError::NeedsCommand)
        );
        Ok(())
    }

    #[test]
    fn names_and_commands_are_checked() {
        assert_eq!(clean_action_name("  Test "), Ok("Test"));
        assert_eq!(clean_action_name("  "), Err(ActionFieldError::NameBlank));
        assert_eq!(
            clean_action_name(&"x".repeat(ACTION_NAME_MAX + 1)),
            Err(ActionFieldError::NameTooLong)
        );
        assert_eq!(
            clean_action_command(" \n "),
            Err(ActionFieldError::CommandBlank)
        );
        assert_eq!(clean_action_command("cargo test\n"), Ok("cargo test\n"));
    }

    #[test]
    fn a_preview_url_is_http_or_https_with_a_host() {
        for good in [
            "http://localhost:3000",
            "HTTPS://example.com/a?b#c",
            "http://[::1]:8080/",
            "http://user@localhost",
        ] {
            assert_eq!(clean_preview_url(good), Ok(good));
        }
        assert_eq!(
            clean_preview_url(" http://localhost "),
            Ok("http://localhost")
        );
        for bad in [
            "",
            "localhost:3000",
            "file:///etc/passwd",
            "javascript://localhost",
            "javascript:alert(1)",
            "http:/localhost",
            "http://",
            "http://:3000",
            "http://user@/x",
            "https:///path",
            "http://local host",
            "http://localhost/\nx",
        ] {
            assert_eq!(
                clean_preview_url(bad),
                Err(ActionFieldError::PreviewUrl),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_wire_form_is_the_canonical_string() -> Result<(), serde_json::Error> {
        let patch: ProjectActionPatch =
            serde_json::from_str(r#"{"name":"Run","shortcut":"option+cmd+r"}"#)?;
        assert_eq!(patch.name.as_deref(), Some("Run"));
        assert!(matches!(patch.shortcut, Patch::Set(ref s) if s.to_string() == "cmd+alt+r"));
        assert_eq!(
            serde_json::from_str::<ProjectActionPatch>(r#"{"shortcut":null}"#)?.shortcut,
            Patch::Clear
        );
        assert!(serde_json::from_str::<ProjectActionPatch>(r#"{"shortcut":"cmd+b"}"#).is_err());
        Ok(())
    }
}
