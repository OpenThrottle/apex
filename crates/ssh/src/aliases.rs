//! The host aliases in the user's `~/.ssh/config`, to offer when adding an SSH host.

use std::path::Path;

/// Aliases named by `Host` lines in `config` and the files it `Include`s (relative ones from
/// `base`, the `~/.ssh` folder). Patterns (`*`, `?`, `!`) are skipped. Sorted, without repeats.
#[must_use]
pub fn config_aliases(config: &Path, base: &Path) -> Vec<String> {
    let mut found = Vec::new();
    read(config, base, 0, &mut found);
    found.sort();
    found.dedup();
    found
}

fn read(path: &Path, base: &Path, depth: u8, found: &mut Vec<String>) {
    if depth > 4 {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        let Some((key, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if key.eq_ignore_ascii_case("host") {
            for word in rest.split_whitespace() {
                let word = word.trim_matches('"');
                if !word.is_empty() && !word.contains(['*', '?', '!', '#']) {
                    found.push(word.to_owned());
                }
            }
        } else if key.eq_ignore_ascii_case("include") {
            for word in rest.split_whitespace() {
                // Only a plain file: a glob is left alone.
                if word.contains(['*', '?']) {
                    continue;
                }
                let include = Path::new(word.trim_matches('"'));
                let full = if include.is_absolute() {
                    include.to_path_buf()
                } else {
                    base.join(include)
                };
                read(&full, base, depth + 1, found);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_skipped_and_includes_followed() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let config = dir.path().join("config");
        std::fs::write(dir.path().join("more"), "Host build\n  HostName b\n")
            .unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(
            &config,
            "Include more\nHost studio mini\n  User me\nHost *\n  ForwardAgent no\nHost !bad x-*\n",
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            config_aliases(&config, dir.path()),
            ["build", "mini", "studio"]
        );
    }
}
