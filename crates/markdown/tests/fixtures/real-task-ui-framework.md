The spike review (2026-11-30) kept both frameworks and asked for more evidence. After the app-screens task has built every core screen in both, decide with the user, and record the decision as a new ADR superseding ADR-08:

- **Inputs:** the UI spike's numbers (task 5: SwiftUI 283 ms vs Dioxus 482 ms to first content, 96 MB vs 217 MB, 183 vs 422 crates, same CPU streaming 2,000 lines/s), and the app-screens task's per-screen cost and friction in both.
- **Questions:** Linux and Windows desktop (ADR-02) against native feel and memory; macOS CI minutes for SwiftUI UI changes (ADR-11); agent ease across two languages.
- **Then:** remove the framework not picked (its crates or `native/apple`, the related xtask commands, and for Dioxus the NCSA exception in `deny.toml`), and update ADR-02 if Linux and Windows desktop are dropped.

The lifecycle and distribution task ships whichever is picked.
