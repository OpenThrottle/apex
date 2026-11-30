//! UniFFI bindings over `app-core` and `client`, consumed by the Swift apps.
//!
//! The generated Swift lives in `native/generated/` and is drift-gated by `cargo xtask codegen
//! --check`. Until the UI spike lands this exports one function, so the binding pipeline is proven
//! end to end from day one (keep-the-door-open rule 3).

// UniFFI's scaffolding macros expand to `unsafe` FFI glue.
#![allow(unsafe_code)]

uniffi::setup_scaffolding!();

// Placeholder edges until the bindings export real screen models.
use ot_app_core as _;
use ot_client as _;

/// The core library's version, so a Swift caller can prove the bindings link and run.
#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_version_is_the_crate_version() {
        assert_eq!(super::core_version(), env!("CARGO_PKG_VERSION"));
    }
}
