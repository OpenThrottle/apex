// Find on page (plan 01a27bad), run in an isolated world of one frame: `(query, current)`.
// Highlights every match of `query` in the frame's visible text (case-insensitive, runs of
// whitespace as one space, across inline elements but not across blocks) with the CSS Custom
// Highlight API, so the page's DOM is never changed; marks match `current` (an index into this
// frame's matches, or out of range for none) and scrolls it into view. An empty query clears.
// Answers `{ count, current }`, `current` -1 when it is not in this frame.
(query, current) => {
  const MATCHES = 'ot-find';
  const CURRENT = 'ot-find-current';
  const CAP = 2000;
  const doc = document;
  const registry = typeof CSS !== 'undefined' && CSS.highlights ? CSS.highlights : null;
  const ours = (sheet) => {
    try {
      return sheet.cssRules.length > 0 && sheet.cssRules[0].cssText.includes(MATCHES);
    } catch (_) {
      return false;
    }
  };
  if (registry) {
    registry.delete(MATCHES);
    registry.delete(CURRENT);
  }
  if (!query) {
    if (doc.adoptedStyleSheets) doc.adoptedStyleSheets = doc.adoptedStyleSheets.filter((s) => !ours(s));
    return { count: 0, current: -1 };
  }
  const root = doc.body || doc.documentElement;
  if (!root || !registry || typeof Highlight === 'undefined') return { count: 0, current: -1 };
  // A constructed sheet: the page's style-src policy does not block it.
  if (doc.adoptedStyleSheets && !doc.adoptedStyleSheets.some(ours)) {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(
      `::highlight(${MATCHES}) { background-color: #fde047; color: #111; }` +
      `::highlight(${CURRENT}) { background-color: #fb923c; color: #111; }`,
    );
    doc.adoptedStyleSheets = [...doc.adoptedStyleSheets, sheet];
  }
  const fold = (text) => {
    let out = '';
    let space = false;
    for (const c of text) {
      if (/\s/.test(c)) {
        if (!space) out += ' ';
        space = true;
      } else {
        out += c.toLowerCase();
        space = false;
      }
    }
    return out;
  };
  const needle = fold(query);
  if (!needle.trim()) return { count: 0, current: -1 };
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA', 'SELECT', 'OPTION', 'HEAD', 'TITLE']);
  const shown = new Map();
  const visible = (el) => {
    if (shown.has(el)) return shown.get(el);
    let yes = !SKIP.has(el.tagName.toUpperCase());
    if (yes && el.checkVisibility) yes = el.checkVisibility({ visibilityProperty: true, checkVisibilityCSS: true });
    shown.set(el, yes);
    return yes;
  };
  const blocks = new Map();
  const blockOf = (el) => {
    let at = el;
    while (at && at !== root) {
      if (blocks.has(at)) return blocks.get(at);
      const display = getComputedStyle(at).display;
      if (!display.startsWith('inline') && display !== 'contents') break;
      at = at.parentElement;
    }
    const block = at || root;
    blocks.set(el, block);
    return block;
  };
  // Text nodes in order, grouped by the block they flow in.
  const groups = [];
  let group = null;
  const walker = doc.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const parent = node.parentElement;
    if (!parent || !node.data || !visible(parent)) continue;
    const block = blockOf(parent);
    if (!group || group.block !== block) {
      group = { block, nodes: [] };
      groups.push(group);
    }
    group.nodes.push(node);
  }
  const ranges = [];
  for (const { nodes } of groups) {
    // The group's folded text, and for each of its characters the node and offset it came from.
    let text = '';
    const from = [];
    let space = false;
    nodes.forEach((node, n) => {
      const data = node.data;
      for (let i = 0; i < data.length; i += 1) {
        const c = data[i];
        if (/\s/.test(c)) {
          if (space) continue;
          space = true;
          text += ' ';
          from.push([n, i]);
        } else {
          space = false;
          const lower = c.toLowerCase();
          text += lower;
          for (let k = 0; k < lower.length; k += 1) from.push([n, i]);
        }
      }
    });
    for (let at = text.indexOf(needle); at !== -1 && ranges.length < CAP; at = text.indexOf(needle, at + needle.length)) {
      const [startNode, startOffset] = from[at];
      const [endNode, endOffset] = from[at + needle.length - 1];
      const range = doc.createRange();
      range.setStart(nodes[startNode], startOffset);
      range.setEnd(nodes[endNode], endOffset + 1);
      ranges.push(range);
    }
    if (ranges.length >= CAP) break;
  }
  const mark = current >= 0 && current < ranges.length ? ranges[current] : null;
  registry.set(MATCHES, new Highlight(...ranges.filter((range) => range !== mark)));
  if (mark) {
    const highlight = new Highlight(mark);
    highlight.priority = 1;
    registry.set(CURRENT, highlight);
    // The frame first, in its parent's page, then the match in the frame.
    try {
      if (window.frameElement) window.frameElement.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    } catch (_) {}
    const box = mark.getBoundingClientRect();
    const off = box.top < 0 || box.bottom > innerHeight || box.left < 0 || box.right > innerWidth;
    const el = mark.startContainer.parentElement;
    if (off && el) el.scrollIntoView({ block: 'center', inline: 'nearest' });
  }
  return { count: ranges.length, current: mark ? current : -1 };
}
