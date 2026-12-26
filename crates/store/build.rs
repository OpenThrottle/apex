//! Tell cargo about the folders the sqlx macros read. On stable Rust they track neither: a new or
//! deleted migration would leave a cached `ot-store` fresh, and a release would ship without it.
//! Cargo compares the newest mtime in each folder, the folder's own included.

fn main() {
    // `sqlx::migrate!` tracks each migration it embedded, but not the folder.
    println!("cargo::rerun-if-changed=../../databases/openthrottle/migrations");
    // `sqlx::query!` tracks nothing it reads here.
    println!("cargo::rerun-if-changed=../../.sqlx");
}
