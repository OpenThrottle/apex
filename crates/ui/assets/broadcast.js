// Broadcast mode (plan 01a2c5ba decision 16): hides sensitive text in the page while the screen is
// shared. Called with the patterns of app-core's `broadcast.rs` to turn it on, and with null to turn it
// off. Nothing here changes text or adds an element: the page's nodes belong to Dioxus.
//
// A match is painted over as a range (CSS Custom Highlight API) where the webview draws one. WebKit
// draws none in a button, an inert part, text that cannot be selected, or text that shares its box with
// blocks or lies straight in a flex or grid box; there, and in a webview without the API, the element
// that holds the text is hidden whole (`data-broadcast-mask`). A field shows no ranges either, so it is
// hidden whole; the live composer is covered through its mirror, whose own nodes get no attribute.
(patterns) => {
  if (!patterns) { window.otBroadcast?.off(); return; }
  if (window.otBroadcast) return;

  const root = document.documentElement;
  const MASK = '\u2022\u2022\u2022\u2022';
  const ATTRIBUTE = 'data-broadcast-mask';
  // Not the page's own text. The settings page says that these are not covered.
  const SKIP = 'script, style, iframe, canvas, .term-host, textarea, option';
  const INLINE = new Set(['a', 'abbr', 'b', 'bdi', 'bdo', 'cite', 'code', 'data', 'del', 'dfn', 'em',
    'font', 'i', 'ins', 'kbd', 'mark', 'q', 's', 'samp', 'small', 'span', 'strong', 'sub', 'sup', 'time',
    'tspan', 'u', 'var', 'wbr']);
  const NOT_TEXT = new Set(['button', 'checkbox', 'color', 'file', 'hidden', 'image', 'password',
    'radio', 'range', 'reset', 'submit']);
  const matchers = patterns.map(({ source, ignoreCase, needsDigit, hint }) =>
    ({ re: new RegExp(source, ignoreCase ? 'gi' : 'g'), needsDigit, hint }));

  // The [start, end] pairs of `text` to hide, in order and apart from each other.
  const merged = (spans) => {
    spans.sort((a, b) => a[0] - b[0]);
    const out = [];
    for (const [start, end] of spans) {
      const last = out[out.length - 1];
      if (last && start <= last[1]) last[1] = Math.max(last[1], end);
      else out.push([start, end]);
    }
    return out;
  };
  const find = (text) => {
    const spans = [];
    for (const { re, needsDigit, hint } of matchers) {
      if (!text.includes(hint)) continue;
      for (const match of text.matchAll(re)) {
        const hidden = match[1] ?? match[0];
        const end = match.index + match[0].length;
        if (!needsDigit || /\d/.test(hidden)) spans.push([end - hidden.length, end]);
      }
    }
    return merged(spans);
  };

  const ranges = window.CSS?.highlights && typeof Highlight === 'function' ? new Highlight() : null;
  if (ranges) {
    ranges.priority = 2147483647;
    CSS.highlights.set('broadcast', ranges);
  }

  const blockOf = (el) => {
    while (INLINE.has(el.localName) && el.parentElement) el = el.parentElement;
    return el;
  };
  // Whether the webview draws a highlight on the text that `el` holds itself.
  const paints = (el) => {
    if (!ranges || el.namespaceURI !== 'http://www.w3.org/1999/xhtml') return false;
    if (el.closest('button, [inert], .md-math')) return false;
    const style = getComputedStyle(el);
    if ((style.webkitUserSelect || style.userSelect) === 'none') return false;
    if (style.display === 'inline') return true;
    if (!['block', 'inline-block', 'flow-root', 'list-item', 'table-cell'].includes(style.display)) return false;
    if (style.columnCount !== 'auto' || style.columnWidth !== 'auto') return false;
    // Beside a block, text gets a box of its own that takes no highlight.
    if (el.childElementCount > 2000) return false;
    for (const child of el.children) {
      const { display, position, float } = getComputedStyle(child);
      if (!display.startsWith('inline') && display !== 'none' && float === 'none'
        && position !== 'absolute' && position !== 'fixed') return false;
    }
    return true;
  };

  // What is hidden now: each block with its ranges and the elements hidden whole.
  const marks = new Map();
  const clear = (block) => {
    const mark = marks.get(block);
    if (!mark) return;
    for (const range of mark.ranges) ranges.delete(range);
    for (const el of mark.whole) el.removeAttribute(ATTRIBUTE);
    marks.delete(block);
  };
  const scan = (block) => {
    clear(block);
    if (!block.isConnected) return;
    // One text over the inline elements, so a key that highlighting split is found whole.
    const parts = [];
    let text = '';
    const collect = (node) => {
      for (let child = node.firstChild; child; child = child.nextSibling) {
        if (child.nodeType === 3) {
          parts.push({ node: child, start: text.length });
          text += child.data;
        } else if (child.nodeType === 1) {
          if (INLINE.has(child.localName)) collect(child);
          else text += '\n';
        }
      }
    };
    collect(block);
    const spans = find(text);
    // And each node alone: joined, two things that only stand side by side can hide a match's start.
    if (parts.length > 1) {
      for (const { node, start } of parts) for (const [a, b] of find(node.data)) spans.push([a + start, b + start]);
    }
    if (!spans.length) return;
    const mark = { ranges: [], whole: new Set() };
    const painted = new Map();
    let from = 0;
    for (const [start, end] of merged(spans)) {
      while (from < parts.length && parts[from].start + parts[from].node.data.length <= start) from++;
      for (let i = from; i < parts.length && parts[i].start < end; i++) {
        const { node, start: at } = parts[i];
        if (!node.data.length) continue;
        const holder = node.parentElement;
        if (!painted.has(holder)) painted.set(holder, paints(holder));
        if (painted.get(holder)) {
          const range = new StaticRange({
            startContainer: node, startOffset: Math.max(0, start - at),
            endContainer: node, endOffset: Math.min(node.data.length, end - at),
          });
          ranges.add(range);
          mark.ranges.push(range);
        } else {
          mark.whole.add(holder.closest('.composer-mirror, .md-math') || holder);
        }
      }
    }
    for (const el of mark.whole) el.setAttribute(ATTRIBUTE, '');
    marks.set(block, mark);
  };

  // A field shows its value, or its placeholder while it is empty.
  const isField = (el) => el.localName === 'textarea' || el.localName === 'select'
    || el.localName === 'input' && !NOT_TEXT.has(el.type);
  const scanField = (el) => {
    if (!el.isConnected || el.closest('.term-host')) return;
    // The live composer's own text is transparent: its mirror shows it.
    const shown = el.classList.contains('live') && ranges ? ''
      : el.localName === 'select' ? (el.selectedOptions[0]?.text || '') : el.value || el.placeholder || '';
    const hide = shown !== '' && find(shown).length > 0;
    if (hide !== el.hasAttribute(ATTRIBUTE)) el.toggleAttribute(ATTRIBUTE, hide);
  };

  // The webview draws a `title` itself, so it says the masked text while this is on.
  const titles = new Map();
  const scanTitle = (el) => {
    const title = el.getAttribute('title');
    if (title !== null && titles.get(el)?.masked === title) return;
    titles.delete(el);
    if (!title) return;
    let masked = '';
    let at = 0;
    for (const [start, end] of find(title)) { masked += title.slice(at, start) + MASK; at = end; }
    if (!at) return;
    masked += title.slice(at);
    titles.set(el, { title, masked });
    el.setAttribute('title', masked);
  };

  const dirty = new Set();
  const visit = (top) => {
    if (top.nodeType === 3) {
      if (top.parentElement) dirty.add(blockOf(top.parentElement));
      return;
    }
    if (top.nodeType !== 1) return;
    // A field is looked at itself; what is inside it is not text of the page.
    const look = (el) => {
      if (isField(el)) scanField(el);
      if (el.hasAttribute('title')) scanTitle(el);
      return el.matches(SKIP) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP;
    };
    if (look(top) === NodeFilter.FILTER_REJECT) return;
    const walker = document.createTreeWalker(top, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT,
      (node) => node.nodeType === 1 ? look(node) : NodeFilter.FILTER_ACCEPT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) dirty.add(blockOf(node.parentElement));
  };
  const flush = () => {
    for (const block of dirty) scan(block);
    dirty.clear();
  };
  // Whether a highlight is drawn can change with the box around it.
  const lookAgain = (within) => {
    for (const block of marks.keys()) if (within.contains(block)) dirty.add(block);
  };

  // The browser hands over a batch of changes before it paints, so new text is never seen first.
  const observer = new MutationObserver((records) => {
    let removed = false;
    for (const { type, target, attributeName, addedNodes, removedNodes } of records) {
      const el = target.nodeType === 1 ? target : target.parentElement;
      if (!el || el.closest(SKIP) && !isField(el)) continue;
      if (type === 'characterData') dirty.add(blockOf(el));
      else if (type === 'attributes') {
        if (attributeName === 'title') scanTitle(el);
        else if (isField(el)) scanField(el);
        else lookAgain(el);
      } else {
        removed ||= removedNodes.length > 0;
        if (isField(el)) scanField(el);
        else {
          for (const node of removedNodes) {
            if (node.nodeType === 3 || INLINE.has(node.localName)) dirty.add(blockOf(el));
          }
          // A block that joins text can take its highlight away.
          if (marks.has(el)) dirty.add(el);
          addedNodes.forEach(visit);
        }
      }
    }
    if (removed) {
      for (const block of [...marks.keys()]) if (!block.isConnected) clear(block);
      for (const el of [...titles.keys()]) if (!el.isConnected) titles.delete(el);
    }
    flush();
  });

  const listening = new AbortController();
  const onField = (event) => { if (event.target?.nodeType === 1 && isField(event.target)) scanField(event.target); };
  for (const name of ['input', 'change', 'focusout']) {
    document.addEventListener(name, onField, { capture: true, signal: listening.signal });
  }
  window.addEventListener('resize', () => { lookAgain(root); flush(); }, { signal: listening.signal });

  // A value set by the app fires no event.
  const setters = [HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement].map(({ prototype }) => {
    const own = Object.getOwnPropertyDescriptor(prototype, 'value');
    Object.defineProperty(prototype, 'value', { ...own,
      set(value) { own.set.call(this, value); window.otBroadcast?.field(this); } });
    return () => Object.defineProperty(prototype, 'value', own);
  });

  window.otBroadcast = {
    field(el) { if (isField(el)) scanField(el); },
    off() {
      observer.disconnect();
      listening.abort();
      setters.forEach((restore) => restore());
      for (const block of [...marks.keys()]) clear(block);
      window.CSS?.highlights?.delete('broadcast');
      for (const [el, { title, masked }] of titles) {
        if (el.getAttribute('title') === masked) el.setAttribute('title', title);
      }
      for (const el of document.querySelectorAll('[' + ATTRIBUTE + ']')) el.removeAttribute(ATTRIBUTE);
      root.removeAttribute('data-broadcast');
      delete window.otBroadcast;
    },
  };
  root.setAttribute('data-broadcast', '');
  visit(document.body);
  flush();
  observer.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true,
    attributeFilter: ['class', 'inert', 'placeholder', 'title', 'type'] });
}
