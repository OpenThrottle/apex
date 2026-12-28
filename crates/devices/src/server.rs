//! The server on an Android device (`android/DeviceServer.java`): putting it there and starting it.
//! It is compiled into this crate, so it always fits this version of `otd`.

use std::path::Path;
use std::sync::LazyLock;

use sha2::{Digest as _, Sha256};

use crate::run::Invocation;

/// What `cargo xtask device-server` compiled.
pub(crate) const SERVER: &[u8] = include_bytes!("../android/device-server.dex");
const FOLDER: &str = "/data/local/tmp";

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

static HASH: LazyLock<String> = LazyLock::new(|| hex(&Sha256::digest(SERVER)));
/// Its file on the device, named after its contents, so another version of `otd` has its own.
static FILE: LazyLock<String> = LazyLock::new(|| format!("ot-device-server-{}.dex", &HASH[..12]));

fn shell(adb: &Path, serial: &str, script: &str) -> Invocation {
    Invocation::new(adb, &["-s", serial, "shell", script])
}

/// The version this crate has, in full.
pub(crate) fn pin() -> &'static str {
    &HASH
}

/// A version as it is shown and as it is in the file's name.
pub(crate) fn short(version: &str) -> &str {
    version.get(..12).unwrap_or(version)
}

/// Asks for the hash of every server on the device. It fails when there is none.
pub(crate) fn list(adb: &Path, serial: &str) -> Invocation {
    shell(
        adb,
        serial,
        &format!("sha256sum {FOLDER}/ot-device-server-*.dex"),
    )
}

/// The versions in [`list`]'s answer. A file whose contents are not what its name says is left out.
pub(crate) fn parse_list(answer: &str) -> Vec<String> {
    let version = |line: &str| {
        let (hash, path) = line.split_once(char::is_whitespace)?;
        let name = format!("/ot-device-server-{}.dex", hash.get(..12)?);
        path.ends_with(&name).then(|| hash.to_owned())
    };
    answer.lines().map(str::trim).filter_map(version).collect()
}

/// What its file is called, on the device and on a machine it is pushed from.
pub(crate) fn file_name() -> &'static str {
    &FILE
}

/// The name it is pushed under, so that a push cut short never looks whole.
fn partial() -> String {
    format!("{FOLDER}/{}.{}", *FILE, std::process::id())
}

pub(crate) fn push(adb: &Path, serial: &str, file: &str) -> Invocation {
    Invocation::new(adb, &["-s", serial, "push", file, &partial()])
}

/// Puts the pushed file in its place.
pub(crate) fn install(adb: &Path, serial: &str) -> Invocation {
    let script = format!("mv {} {FOLDER}/{}", partial(), *FILE);
    shell(adb, serial, &script)
}

/// Removes the other versions. A server that runs from one of those keeps running.
pub(crate) fn remove_others(adb: &Path, serial: &str) -> Invocation {
    let script = format!(
        "for f in {FOLDER}/ot-device-server-*.dex; do [ \"$f\" = {FOLDER}/{} ] || rm -f \"$f\"; done",
        *FILE
    );
    shell(adb, serial, &script)
}

/// Starts it. Its stdin and stdout carry [`crate::wire`]; `-T` keeps them free of a terminal's changes.
pub(crate) fn start(adb: &Path, serial: &str) -> Invocation {
    let script = format!(
        "CLASSPATH={FOLDER}/{} exec app_process / DeviceServer",
        *FILE
    );
    Invocation::new(adb, &["-s", serial, "shell", "-T", &script])
}

/// What a device that has this version answers to [`list`].
pub(crate) fn hash_line() -> String {
    format!("{}  {FOLDER}/{}\n", *HASH, *FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiled_server_is_the_one_in_the_source() {
        let source = include_bytes!("../android/DeviceServer.java");
        assert_eq!(
            hex(&Sha256::digest(source)),
            include_str!("../android/source.sha256").trim(),
            "DeviceServer.java changed: run `cargo xtask device-server`"
        );
    }

    #[test]
    fn only_a_whole_copy_is_a_version() {
        let other = format!("{}  {FOLDER}/{}\n", "0".repeat(64), *FILE);
        let old = format!(
            "{}  {FOLDER}/ot-device-server-{}.dex\n",
            "1".repeat(64),
            "1".repeat(12)
        );
        let listed = parse_list(&format!("{other}{old}{}\n", hash_line()));
        assert_eq!(listed, ["1".repeat(64), pin().to_owned()]);
    }
}
