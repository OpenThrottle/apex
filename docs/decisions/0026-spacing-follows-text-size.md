# ADR-26: Spacing and line heights follow the text size, on a roomier base

- **Status:** Accepted
- **Date:** 2026-11-30
- **Source:** OT plan `8d93b4d4-5fb9-4ef3-b681-6d24da84824a`, task "Decide the scaling model and
  new base rhythm in an ADR". Follows plan `1bcbbb52-1143-4cd4-abc2-e903925624ca` (text zoom, #8).

## Context

PR #8 added text zoom: ⌘+ / ⌘− step `ot_app_core::TextScale` through 85–200%, and only font sizes
follow it (`--ot-text-scale` in CSS, `otTextScale` in SwiftUI). Spacing, radii and widths stayed
fixed, so at 175–200% text fills fixed 4–12 px padding and rows look cramped, and at 85% the same
padding looks loose. A handful of sizes that sit beside text (tab icons, badges, field columns)
already multiply by the scale by hand, which shows the rule is wrong rather than the exceptions.

The base rhythm is also tight for a desktop app. Screen and card insets are 16 px where the macOS
guidelines use 20 pt for window content, the body line height is 1.4, and spacing literals (`2px`,
`3px`, `1px 6px`, `xs + 2`) sit outside the token scale in both view layers.

## Decision

**What scales.** Everything that is measured in text: font sizes, spacing (`space` tokens),
line heights, and layout widths that hold text (sidebar, chat list, reading width). The scale is
applied once, in the generated tokens, never by hand in a view.

**What stays fixed.** Radii, hairline borders and rules (1–3 px), focus outlines and shadows. They
are chrome, and growing them reads as a blurrier UI rather than bigger text.

**The ladder keeps its name and its stored values.** `TextScale`, its 85–200% steps and the stored
percentage are unchanged, as are the menu labels (Increase Text Size, …). The meaning widens from
"the font size" to "the size of text and the room around it", the same way Dynamic Type grows
spacing on iOS. Nothing stored needs a migration.

**The base rhythm**, in `crates/design-tokens/tokens.toml`:

| Group | Before | After |
| --- | --- | --- |
| `space` | xs 4, sm 8, md 12, lg 16, xl 24 | **xxs 2**, xs 4, sm 8, md 12, **lg 20**, **xl 32** |
| `line-height` | none (1.4 body, 1.25 headings, 1.45–1.5 code, inline) | **none 1**, **tight 1.25**, **body 1.5**, **code 1.5** |
| `layout` | none (188, 272, 820 px inline) | **sidebar 188**, **list 272**, **reading 820** |
| `font-size` | unchanged | unchanged: 13 pt body is the macOS standard |
| `radius` | unchanged | unchanged, and not scaled |

`lg` and `xl` carry screen, card and empty-state insets, so moving them to 20 and 32 is what makes
the layout roomier; the small steps that set row and control density stay put. Every value stays on
the 4 pt grid apart from `xxs`, which replaces the 1–3 px literals.

**How each view layer applies it.**

- CSS: `--ot-space-*` and `--ot-layout-*` are generated as `calc(<n>px * var(--ot-text-scale))`,
  like the font sizes; `--ot-line-height-*` are unitless, so they scale with the font for free.
- SwiftUI: spacing goes through modifiers and stacks that read `otTextScale` (as `otFont` does),
  never a bare `Tokens.Space` constant in a view. On iOS the same values are `@ScaledMetric`
  relative to `.body`, so Dynamic Type grows spacing with text, and `otTextScale` stays 1 there.
- A check in `cargo xtask ci` refuses raw spacing and line-height numbers outside the token files,
  so the rule holds after this change.

## Consequences

- At every ladder step the layout is the 100% layout, magnified, apart from chrome; screens that
  fit at 100% need about twice the room at 200%, so narrow-window breakpoints are checked there.
- Screens get roomier at 100% too: about 4 px more inset on each side of a screen or card.
- SwiftUI views lose bare `Tokens.Space` use, which costs a modifier per padding but keeps the
  two view layers saying the same thing (ADR-22).
- Changing a spacing value is a token edit, and both apps follow it.
