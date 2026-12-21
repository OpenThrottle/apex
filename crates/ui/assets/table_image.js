// Draws one reply table to a 2x PNG, from the layout the page already has: each element's
// background and borders, then each word where the page put it. A table wider than its scroller
// is laid out in full, so the picture holds all of it. Drawn by hand because a canvas fed an SVG
// <foreignObject> may be refused as tainted, and a web view snapshot holds only what is on screen.
const id = await dioxus.recv();
try {
  const table = document.querySelector(`[data-md-table="${id}"] table`);
  if (!table) throw new Error("The table is no longer on the page");
  await document.fonts.ready;
  const box = table.getBoundingClientRect();
  const pad = 12;
  const scale = 2;
  const width = Math.ceil(box.width) + pad * 2;
  const height = Math.ceil(box.height) + pad * 2;
  const canvas = document.createElement("canvas");
  canvas.width = width * scale;
  canvas.height = height * scale;
  // WebKit's limits: past them a canvas draws nothing.
  if (canvas.width > 16384 || canvas.height > 16384 || canvas.width * canvas.height > 100e6) {
    throw new Error("The table is too large to copy as an image");
  }
  const ctx = canvas.getContext("2d");
  ctx.scale(scale, scale);
  ctx.fillStyle = getComputedStyle(document.body).backgroundColor;
  ctx.fillRect(0, 0, width, height);
  ctx.translate(pad - box.left, pad - box.top);

  for (const el of [table, ...table.querySelectorAll("*")]) {
    const style = getComputedStyle(el);
    const cell = el.tagName === "TD" || el.tagName === "TH";
    for (const r of el.getClientRects()) {
      ctx.fillStyle = style.backgroundColor;
      ctx.beginPath();
      ctx.roundRect(r.left, r.top, r.width, r.height, parseFloat(style.borderTopLeftRadius) || 0);
      ctx.fill();
      if (cell) {
        ctx.strokeStyle = style.borderTopColor;
        ctx.lineWidth = 1;
        ctx.strokeRect(r.left, r.top, r.width, r.height);
      }
    }
  }

  const walker = document.createTreeWalker(table, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });
  const rectsOf = (node, start, end) => {
    range.setStart(node, start);
    range.setEnd(node, end);
    return [...range.getClientRects()].filter((r) => r.width > 0);
  };
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const el = node.parentElement;
    const style = getComputedStyle(el);
    ctx.font = `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    ctx.fillStyle = style.color;
    ctx.textBaseline = "alphabetic";
    const draw = (text, r) => {
      const m = ctx.measureText(text);
      const content = m.fontBoundingBoxAscent + m.fontBoundingBoxDescent;
      const baseline = r.top + (r.height - content) / 2 + m.fontBoundingBoxAscent;
      ctx.fillText(text, r.left, baseline);
      if (el.closest("del")) ctx.fillRect(r.left, r.top + r.height / 2, r.width, 1);
    };
    for (const word of node.data.matchAll(/\S+/g)) {
      const rects = rectsOf(node, word.index, word.index + word[0].length);
      if (rects.length === 1) {
        draw(word[0], rects[0]);
        continue;
      }
      // A word broken over two lines: place it letter by letter.
      for (const { segment, index } of graphemes.segment(word[0])) {
        const at = word.index + index;
        const [r] = rectsOf(node, at, at + segment.length);
        if (r) draw(segment, r);
      }
    }
  }
  dioxus.send({ png: canvas.toDataURL("image/png") });
} catch (error) {
  dioxus.send({ error: String(error?.message ?? error) });
}
