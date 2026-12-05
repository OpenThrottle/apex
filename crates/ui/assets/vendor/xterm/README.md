# Vendored xterm.js

The terminal panel's renderer, copied unmodified from the npm tarballs (the source-map comments
are removed):

| File | From |
| --- | --- |
| `xterm.js`, `xterm.css` | `@xterm/xterm` 6.0.0 (`lib/xterm.js`, `css/xterm.css`) |
| `addon-fit.js` | `@xterm/addon-fit` 0.11.0 (`lib/addon-fit.js`) |
| `addon-webgl.js` | `@xterm/addon-webgl` 0.19.0 (`lib/addon-webgl.js`), the WebGL2 renderer for xterm.js 6.0 |
| `LICENSE` | MIT, The xterm.js authors (the same text ships in all three packages) |

`ot-ui` compiles them into the binary (`include_str!`) and injects them into the page; nothing is
loaded from a network at runtime. To update, `npm pack @xterm/xterm @xterm/addon-fit
@xterm/addon-webgl` and copy the same files.
