//! Tell cargo about the offline query data `sqlx::query!` reads, which it does not track on stable
//! Rust. `ot-store` does the same in its own `build.rs`; this crate does not depend on it.

fn main() {
    println!("cargo::rerun-if-changed=../../.sqlx");
}
