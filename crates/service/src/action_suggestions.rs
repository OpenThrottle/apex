//! Suggested actions read from a repository's files: today the root `package.json`'s scripts
//! (plan 01a24fee). [`suggest_from_package_json`] is pure; `actions.suggest` reads the file and
//! lists the lockfiles beside it on each call: nothing is stored or watched.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use ot_api::domain::{
    ActionSuggestion, ActionSuggestionSource, MAX_ACTIONS_PER_REPOSITORY, clean_action_command,
    clean_action_name,
};
use ot_api::domain::{CheckoutKind, RepositoryId};
use ot_api::{ApiError, RpcResult};
use serde::Deserialize;
use serde::de::{MapAccess, Visitor};

use crate::Service;
use crate::rpc::store_error;

/// A `package.json` larger than this is not read: no suggestions.
const MAX_PACKAGE_JSON_BYTES: u64 = 1024 * 1024;

impl Service {
    /// `actions.suggest`: the primary checkout's `package.json` scripts, read now. An unknown
    /// repository is `NOT_FOUND`; no primary checkout or no readable file is an empty list.
    pub(crate) async fn actions_suggest_impl(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<Vec<ActionSuggestion>> {
        if self
            .store
            .get_repository(repository)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound("repository".to_owned()).into());
        }
        let Some(primary) = self
            .store
            .list_checkouts(Some(repository))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
        else {
            return Ok(Vec::new());
        };
        tokio::task::spawn_blocking(move || suggest_in(Path::new(&primary.path)))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }
}

/// The suggestions for the checkout at `folder`: none when its `package.json` is missing,
/// unreadable or over [`MAX_PACKAGE_JSON_BYTES`].
fn suggest_in(folder: &Path) -> Vec<ActionSuggestion> {
    use std::io::Read as _;

    let Ok(file) = std::fs::File::open(folder.join("package.json")) else {
        return Vec::new();
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Vec::new();
    }
    // Read one byte past the cap, so a file that grew since it was opened is still refused.
    let mut text = String::new();
    if file
        .take(MAX_PACKAGE_JSON_BYTES + 1)
        .read_to_string(&mut text)
        .is_err()
        || text.len() as u64 > MAX_PACKAGE_JSON_BYTES
    {
        return Vec::new();
    }
    let lockfiles: Vec<&str> = LOCKFILES
        .iter()
        .map(|&(file, _)| file)
        .filter(|file| folder.join(file).is_file())
        .collect();
    suggest_from_package_json(&text, &lockfiles)
}

/// The package managers a script can be run with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    /// The command that runs it.
    const fn program(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }

    /// The manager named by a `packageManager` field such as `pnpm@9.1.0`, if it is one we know.
    fn from_field(field: &str) -> Option<Self> {
        let name = field.split('@').next().unwrap_or_default().trim();
        match name {
            "npm" => Some(Self::Npm),
            "pnpm" => Some(Self::Pnpm),
            "yarn" => Some(Self::Yarn),
            "bun" => Some(Self::Bun),
            _ => None,
        }
    }
}

/// The lockfiles that name a package manager, in the order they are tried when several are
/// present. The caller passes the ones found beside `package.json`.
pub(crate) const LOCKFILES: &[(&str, PackageManager)] = &[
    ("pnpm-lock.yaml", PackageManager::Pnpm),
    ("yarn.lock", PackageManager::Yarn),
    ("bun.lock", PackageManager::Bun),
    ("bun.lockb", PackageManager::Bun),
    ("package-lock.json", PackageManager::Npm),
];

/// Scripts npm runs by itself around installing and publishing, never worth a button.
const LIFECYCLE_SCRIPTS: &[&str] = &[
    "install",
    "prepare",
    "prepublishOnly",
    "prepack",
    "postpack",
    "publish",
    "version",
];

/// One suggestion per script of `package_json`'s root `scripts` object, in file order, each run
/// as `<pm> run <script>`. `lockfiles` holds the file names present beside it (see [`LOCKFILES`]).
///
/// The package manager is the `packageManager` field's, else the first lockfile's, else npm.
/// Lifecycle scripts are skipped: the fixed npm ones and any `pre<x>` / `post<x>` whose `<x>` is
/// also a script. So is a script whose name or command could not be saved as an action. At most
/// [`MAX_ACTIONS_PER_REPOSITORY`] come back. A file that cannot be read as JSON, or whose
/// `scripts` is missing or not an object of strings, gives none.
pub(crate) fn suggest_from_package_json(
    package_json: &str,
    lockfiles: &[&str],
) -> Vec<ActionSuggestion> {
    let Ok(manifest) = serde_json::from_str::<PackageJson>(package_json) else {
        return Vec::new();
    };
    let Some(Scripts(scripts)) = manifest.scripts else {
        return Vec::new();
    };
    let manager = manifest
        .package_manager
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(PackageManager::from_field)
        .or_else(|| {
            LOCKFILES
                .iter()
                .find(|(file, _)| lockfiles.contains(file))
                .map(|&(_, manager)| manager)
        })
        .unwrap_or(PackageManager::Npm);
    let names: HashSet<&str> = scripts.iter().map(|(name, _)| name.as_str()).collect();
    let is_lifecycle = |name: &str| {
        LIFECYCLE_SCRIPTS.contains(&name)
            || ["pre", "post"].iter().any(|prefix| {
                name.strip_prefix(prefix)
                    .is_some_and(|base| !base.is_empty() && names.contains(base))
            })
    };
    scripts
        .iter()
        .filter(|(name, _)| !is_lifecycle(name))
        .filter_map(|(script, body)| {
            let name = clean_action_name(script).ok()?;
            clean_action_command(body).ok()?;
            Some(ActionSuggestion {
                name: name.to_owned(),
                command: format!("{} run {script}", manager.program()),
                source: ActionSuggestionSource::PackageJson,
            })
        })
        .take(MAX_ACTIONS_PER_REPOSITORY)
        .collect()
}

/// The parts of a `package.json` read here; everything else is ignored.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackageJson {
    /// Kept loose so a non-string value falls back to the lockfile instead of failing the file.
    #[serde(default)]
    package_manager: Option<serde_json::Value>,
    #[serde(default)]
    scripts: Option<Scripts>,
}

/// The `scripts` object in file order (`serde_json`'s map sorts its keys). A repeated key keeps
/// its first place and value.
struct Scripts(Vec<(String, String)>);

impl<'de> Deserialize<'de> for Scripts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScriptsVisitor;

        impl<'de> Visitor<'de> for ScriptsVisitor {
            type Value = Scripts;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of script names to commands")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scripts, A::Error> {
                let mut scripts: Vec<(String, String)> = Vec::new();
                while let Some((name, command)) = map.next_entry::<String, String>()? {
                    if !scripts.iter().any(|(seen, _)| *seen == name) {
                        scripts.push((name, command));
                    }
                }
                Ok(Scripts(scripts))
            }
        }

        deserializer.deserialize_map(ScriptsVisitor)
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::ACTION_NAME_MAX;

    use super::*;

    fn commands(package_json: &str, lockfiles: &[&str]) -> Vec<String> {
        suggest_from_package_json(package_json, lockfiles)
            .into_iter()
            .map(|suggestion| suggestion.command)
            .collect()
    }

    const BUILD: &str = r#"{"scripts":{"build":"tsc"}}"#;

    #[test]
    fn the_package_manager_field_names_the_runner() {
        for (field, program) in [
            ("npm@10.2.0", "npm"),
            ("pnpm@9.1.0", "pnpm"),
            ("yarn@4.1.1+sha256.abc", "yarn"),
            ("bun@1.1.0", "bun"),
        ] {
            let json = format!(r#"{{"packageManager":"{field}","scripts":{{"build":"tsc"}}}}"#);
            assert_eq!(commands(&json, &[]), [format!("{program} run build")]);
        }
    }

    #[test]
    fn a_lockfile_names_the_runner_without_the_field() {
        for (lockfile, program) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("package-lock.json", "npm"),
        ] {
            assert_eq!(
                commands(BUILD, &[lockfile]),
                [format!("{program} run build")],
                "{lockfile}"
            );
        }
    }

    #[test]
    fn npm_is_the_default() {
        assert_eq!(commands(BUILD, &[]), ["npm run build"]);
        // An unknown or non-string field falls through too.
        assert_eq!(
            commands(
                r#"{"packageManager":"deno@2","scripts":{"build":"tsc"}}"#,
                &[]
            ),
            ["npm run build"]
        );
        assert_eq!(
            commands(
                r#"{"packageManager":7,"scripts":{"build":"tsc"}}"#,
                &["yarn.lock"]
            ),
            ["yarn run build"]
        );
    }

    #[test]
    fn the_field_wins_over_a_lockfile() {
        let json = r#"{"packageManager":"pnpm@9.1.0","scripts":{"build":"tsc"}}"#;
        assert_eq!(commands(json, &["yarn.lock"]), ["pnpm run build"]);
    }

    #[test]
    fn a_suggestion_carries_name_command_and_source() {
        assert_eq!(
            suggest_from_package_json(BUILD, &[]),
            [ActionSuggestion {
                name: "build".to_owned(),
                command: "npm run build".to_owned(),
                source: ActionSuggestionSource::PackageJson,
            }]
        );
    }

    #[test]
    fn lifecycle_scripts_are_skipped() {
        let json = r#"{"scripts":{
            "prebuild":"rm -rf dist","build":"tsc","postbuild":"echo done",
            "install":"node-gyp rebuild","prepare":"husky","prepublishOnly":"npm test",
            "prepack":"x","postpack":"y","publish":"z","version":"v",
            "test":"vitest"
        }}"#;
        assert_eq!(commands(json, &[]), ["npm run build", "npm run test"]);
    }

    #[test]
    fn a_pre_script_without_its_base_is_kept() {
        let json = r#"{"scripts":{"preview":"vite preview","postinstall-check":"x","pre":"y"}}"#;
        assert_eq!(
            commands(json, &[]),
            [
                "npm run preview",
                "npm run postinstall-check",
                "npm run pre"
            ]
        );
    }

    #[test]
    fn file_order_is_kept() {
        let json = r#"{"scripts":{"zeta":"z","alpha":"a","mid":"m"}}"#;
        assert_eq!(
            commands(json, &[]),
            ["npm run zeta", "npm run alpha", "npm run mid"]
        );
    }

    #[test]
    fn unreadable_files_give_nothing() {
        for json in [
            "{not json",
            "",
            "[]",
            r#"{"name":"app"}"#,
            r#"{"scripts":null}"#,
            r#"{"scripts":["build"]}"#,
            r#"{"scripts":{"build":1}}"#,
        ] {
            assert!(suggest_from_package_json(json, &[]).is_empty(), "{json}");
        }
    }

    #[test]
    fn unsavable_scripts_are_skipped() {
        let long = "x".repeat(ACTION_NAME_MAX + 1);
        let json = format!(r#"{{"scripts":{{"{long}":"a","   ":"b","empty":"  ","ok":"c"}}}}"#);
        assert_eq!(commands(&json, &[]), ["npm run ok"]);
    }

    #[test]
    fn suggestions_stop_at_the_action_limit() {
        let scripts: Vec<String> = (0..MAX_ACTIONS_PER_REPOSITORY + 5)
            .map(|i| format!(r#""s{i}":"echo {i}""#))
            .collect();
        let json = format!(r#"{{"scripts":{{{}}}}}"#, scripts.join(","));
        let suggestions = commands(&json, &[]);
        assert_eq!(suggestions.len(), MAX_ACTIONS_PER_REPOSITORY);
        assert_eq!(suggestions.first().map(String::as_str), Some("npm run s0"));
    }

    #[test]
    fn a_checkout_is_read_with_its_lockfiles_and_an_oversized_file_is_refused() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        assert!(suggest_in(dir.path()).is_empty());

        std::fs::write(dir.path().join("package.json"), BUILD)?;
        std::fs::write(dir.path().join("yarn.lock"), "")?;
        let read: Vec<String> = suggest_in(dir.path())
            .into_iter()
            .map(|suggestion| suggestion.command)
            .collect();
        assert_eq!(read, ["yarn run build"]);

        let padding = " ".repeat(usize::try_from(MAX_PACKAGE_JSON_BYTES)?);
        std::fs::write(dir.path().join("package.json"), format!("{padding}{BUILD}"))?;
        assert!(suggest_in(dir.path()).is_empty());
        Ok(())
    }
}
