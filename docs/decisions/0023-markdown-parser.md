# ADR-23: Parse Markdown with pulldown-cmark, plus a small linkify pass

- **Status:** Accepted
- **Date:** 2026-11-30
- **Source:** OT plan `ae2ec75c-583a-48c0-ae9e-306c9ca99b9e`, task "Pick the Markdown parser and
  record it as ADR-23"

## Context

Plan and task descriptions are written in Markdown, and every screen shows them as raw text. Both
UIs (ADR-22) need to render them from the same parser, so the new `ot-markdown` crate parses into
an owned, typed tree that SwiftUI and Dioxus each render natively.

The candidates were measured on the real corpus: every non-empty plan and task description in the
apex database. That is 9,789 documents and 9.5 MB, and the largest is 15 KB. Each parser ran with
the GFM subset below turned on (comrak also had autolinks on), on an M-series Mac, as a release
build.

| | pulldown-cmark 0.13.6 | comrak 1.2.0 | markdown (markdown-rs) 1.0.0 |
| --- | --- | --- | --- |
| Shape | Pull parser (events) | Arena AST | mdast AST |
| Parse the whole corpus | **43 ms** | 162 ms | 1,407 ms |
| Parse the largest document | **30 µs** | 103 µs | 992 µs |
| Transitive crates | 4 (bitflags, memchr, unicase) | 18 (proc macros, SIMD, phf, unicode tables) | 2 (unicode-id) |
| New to the lockfile | 2 (bitflags and memchr are already there) | 16 | 2 |
| `cargo deny check` with our `deny.toml` | passes | **fails**: `Unicode-DFS-2016` is not allowed | passes |
| Release binary growth (LTO, stripped) | +265 KB | +463 KB | +447 KB |
| Static library growth (aarch64-apple, the iOS library's architecture) | +2.4 MB | +4.7 MB | +3.2 MB |
| Bare-URL autolinks | no | yes | yes |

The static library numbers were measured for `aarch64-apple-darwin`. iOS uses the same architecture
and code generation, so the differences carry over to the iOS library. All three versions were the newest on crates.io on 2026-11-30.

What the corpus uses, by number of documents: inline code 6,140, bullet lists 2,996, strong 2,450,
ordered lists 1,039, headings 976, emphasis 440, fenced code 255, raw HTML 254 (mostly `<T>`-style
generics and placeholders written as text), **bare URLs 203 (241 URLs)**, tables 98, block quotes 92,
rules 65, explicit links 45, task lists 24, strikethrough 7, indented code 4. No document has an
image or a footnote.

## Decision

`ot-markdown` uses **pulldown-cmark**, with `default-features = false` (no `html` module, no
`getopts` binary) and these options only:

- `ENABLE_TABLES`, `ENABLE_TASKLISTS` and `ENABLE_STRIKETHROUGH`
- footnotes, math, heading attributes, smart punctuation, metadata blocks, definition lists,
  wikilinks and GFM alerts stay off. They degrade to plain text, and none appears in the corpus.

**Bare URLs autolink.** 203 descriptions, 2% of the corpus, carry 241 bare URLs (PR links, docs),
and a link you cannot click is the most visible gap a reader would notice. pulldown-cmark does not
autolink, so `ot-markdown` runs a small linkify pass over text runs outside links and code. It
matches `http://` and `https://` up to whitespace or `<`, then trims trailing punctuation
(`.,;:!?'"`) and any closing `)` that has no matching `(`. That is a few dozen lines and has no new
dependency. `www.` without a scheme is not linked.

Raw HTML, both blocks and inlines, is kept as literal text. The 254 documents that contain it are
writing about code, not embedding markup.

## Consequences

- pulldown-cmark is the fastest parser by a factor of 4 to 30, which leaves room to parse streaming
  run output later. Only two crates are new to the lockfile.
- The tree is ours: `ot-markdown` turns the event stream into an owned `Document`, so pulldown-cmark
  stays a private implementation detail and can be swapped without touching either UI.
- We own the linkify pass and its edge cases. It is tested with fixtures from the corpus.
- comrak would need a `deny.toml` exception for `Unicode-DFS-2016` and 16 new crates. markdown-rs is
  30 times slower. Revisit if we need full GFM fidelity (for example the tag filter or extended
  www autolinks) or an mdast tree that is compatible with the JS ecosystem.
