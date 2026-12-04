//! Which icon a file path draws with, decided once here and shared by the `@` menu, the composer's
//! mention pills and the transcript's filename pills (both UIs, through FFI to Swift). The views map
//! a [`FileIconKind`] to a glyph and a colour token; they never look at an extension themselves.

/// The kind of icon a path draws with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileIconKind {
    Folder,
    Rust,
    TypeScript,
    JavaScript,
    Swift,
    Markdown,
    Json,
    /// `toml`, `yaml`, `ini`, `.env`, and build files such as `Dockerfile` and `Makefile`.
    Config,
    Css,
    Html,
    Sql,
    Shell,
    Image,
    /// Lock files: `*.lock`, `package-lock.json`.
    Lock,
    /// Anything else.
    #[default]
    File,
}

/// The icon for `path`. A trailing `/` is a folder. A known filename wins over its extension
/// (`Cargo.lock` is a lock file, `package-lock.json` too); otherwise the extension decides,
/// ignoring case. A dotfile with no further extension (`.gitignore`) is a plain file, except `.env`.
#[must_use]
pub fn file_icon(path: &str) -> FileIconKind {
    if path.ends_with('/') {
        return FileIconKind::Folder;
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    match name.as_str() {
        "package-lock.json" | "npm-shrinkwrap.json" => return FileIconKind::Lock,
        "dockerfile" | "makefile" | "justfile" | "containerfile" => return FileIconKind::Config,
        ".env" => return FileIconKind::Config,
        _ => {}
    }
    if name.starts_with(".env.") {
        return FileIconKind::Config;
    }
    // `.gitignore` has no extension: the leading dot names the file, it does not start one.
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return FileIconKind::File;
    };
    if stem.is_empty() {
        return FileIconKind::File;
    }
    match ext {
        "rs" => FileIconKind::Rust,
        "ts" | "tsx" | "mts" | "cts" => FileIconKind::TypeScript,
        "js" | "jsx" | "mjs" | "cjs" => FileIconKind::JavaScript,
        "swift" => FileIconKind::Swift,
        "md" | "mdx" => FileIconKind::Markdown,
        "json" | "jsonc" => FileIconKind::Json,
        "toml" | "yaml" | "yml" | "ini" | "env" => FileIconKind::Config,
        "css" | "scss" => FileIconKind::Css,
        "html" | "htm" => FileIconKind::Html,
        "sql" => FileIconKind::Sql,
        "sh" | "bash" | "zsh" | "fish" => FileIconKind::Shell,
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" => FileIconKind::Image,
        "lock" => FileIconKind::Lock,
        _ => FileIconKind::File,
    }
}

/// What a sent mention shows: the path's last segment, a folder keeping its trailing `/`
/// (`crates/app-core/` → `app-core/`).
#[must_use]
pub fn mention_label(path: &str) -> &str {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let start = trimmed.rfind('/').map_or(0, |at| at + 1);
    &path[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_extension_picks_its_kind() {
        let cases = [
            ("src/lib.rs", FileIconKind::Rust),
            ("a.ts", FileIconKind::TypeScript),
            ("a.tsx", FileIconKind::TypeScript),
            ("a.mts", FileIconKind::TypeScript),
            ("a.cts", FileIconKind::TypeScript),
            ("a.js", FileIconKind::JavaScript),
            ("a.jsx", FileIconKind::JavaScript),
            ("a.mjs", FileIconKind::JavaScript),
            ("a.cjs", FileIconKind::JavaScript),
            ("App.swift", FileIconKind::Swift),
            ("README.md", FileIconKind::Markdown),
            ("page.mdx", FileIconKind::Markdown),
            ("data.json", FileIconKind::Json),
            ("Cargo.toml", FileIconKind::Config),
            ("ci.yaml", FileIconKind::Config),
            ("ci.yml", FileIconKind::Config),
            ("setup.ini", FileIconKind::Config),
            ("prod.env", FileIconKind::Config),
            ("app.css", FileIconKind::Css),
            ("app.scss", FileIconKind::Css),
            ("index.html", FileIconKind::Html),
            ("001_init.sql", FileIconKind::Sql),
            ("run.sh", FileIconKind::Shell),
            ("run.bash", FileIconKind::Shell),
            ("rc.zsh", FileIconKind::Shell),
            ("conf.fish", FileIconKind::Shell),
            ("logo.png", FileIconKind::Image),
            ("a.jpg", FileIconKind::Image),
            ("a.jpeg", FileIconKind::Image),
            ("a.gif", FileIconKind::Image),
            ("a.svg", FileIconKind::Image),
            ("a.webp", FileIconKind::Image),
            ("favicon.ico", FileIconKind::Image),
            ("yarn.lock", FileIconKind::Lock),
            ("notes.txt", FileIconKind::File),
            ("LICENSE", FileIconKind::File),
        ];
        for (path, kind) in cases {
            assert_eq!(file_icon(path), kind, "{path}");
        }
    }

    #[test]
    fn known_filenames_win_over_the_extension() {
        assert_eq!(file_icon("Cargo.lock"), FileIconKind::Lock);
        assert_eq!(file_icon("web/package-lock.json"), FileIconKind::Lock);
        assert_eq!(file_icon("Dockerfile"), FileIconKind::Config);
        assert_eq!(file_icon("sub/Makefile"), FileIconKind::Config);
        assert_eq!(file_icon(".env"), FileIconKind::Config);
        assert_eq!(file_icon(".env.local"), FileIconKind::Config);
    }

    #[test]
    fn a_dotfile_with_no_extension_is_a_plain_file() {
        assert_eq!(file_icon(".gitignore"), FileIconKind::File);
        assert_eq!(file_icon("a/.editorconfig"), FileIconKind::File);
    }

    #[test]
    fn folders_case_and_spaces() {
        assert_eq!(file_icon("crates/app-core/"), FileIconKind::Folder);
        assert_eq!(file_icon("SRC/MAIN.RS"), FileIconKind::Rust);
        assert_eq!(file_icon("Logo.PNG"), FileIconKind::Image);
        assert_eq!(file_icon("my docs/read me.md"), FileIconKind::Markdown);
    }

    #[test]
    fn the_label_is_the_last_segment() {
        assert_eq!(mention_label("crates/app-core/src/lib.rs"), "lib.rs");
        assert_eq!(mention_label("lib.rs"), "lib.rs");
        assert_eq!(mention_label("databases/migrations/"), "migrations/");
        assert_eq!(mention_label("migrations/"), "migrations/");
        assert_eq!(mention_label("my docs/read me.md"), "read me.md");
    }
}
