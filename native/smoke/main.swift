// The UniFFI smoke test: Swift calls into the Rust core through the committed bindings.
// `cargo xtask swift-smoke` compiles this against libot_ffi.a and checks what it prints.
print("ot-ffi core \(coreVersion())")
