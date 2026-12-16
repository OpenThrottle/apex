// The element picker (plan 01a27bad): `(mode, x, y)`, run in a page. The point is in the page's
// viewport, in CSS pixels.
//
// A streamed tab runs it in an isolated world of its main frame, once per pointer move or click:
// - 'hover' draws the overlay over the element at the point, with its tag and size, and answers
//   `{ tag, width, height }`, or null over no element;
// - 'pick' removes the overlay and answers the element at the point (see `describe`), or null;
// - 'clear' removes the overlay.
// A native tab runs it in the page's own world, once: 'listen' draws the overlay as the pointer
// moves, and a click (or Esc) removes it and its listeners and posts
// `{ otPick: <the element> }` (or `{ otPick: null }`) to the app through `window.ipc`;
// 'unlisten' removes both without posting.
//
// The overlay is one element at the end of the document, drawn in a shadow root so the page's
// styles do not reach it, and never under the pointer (`pointer-events: none`). A new document
// has none; the app removes it on a navigation within the document.
(mode, x, y) => {
  const doc = document;
  const MARK = 'data-ot-pick-overlay';
  const TEXT_CAP = 20000;
  const HTML_CAP = 50000;
  const remove = () => {
    for (const old of doc.querySelectorAll(`[${MARK}]`)) old.remove();
  };
  const at = (px, py) => {
    const el = doc.elementFromPoint(px, py);
    return el && !el.hasAttribute(MARK) ? el : null;
  };
  const tagOf = (el) => el.tagName.toLowerCase();
  const draw = (el) => {
    let host = doc.querySelector(`[${MARK}]`);
    if (!host || !host.shadowRoot) {
      remove();
      host = doc.createElement('div');
      host.setAttribute(MARK, '');
      host.style.cssText =
        'all: initial; position: fixed; inset: 0; pointer-events: none; z-index: 2147483647;';
      const root = host.attachShadow({ mode: 'open' });
      root.innerHTML =
        '<style>' +
        '.box { position: fixed; box-sizing: border-box; background: rgba(59, 130, 246, 0.18);' +
        ' border: 2px solid #3b82f6; border-radius: 2px; }' +
        '.tag { position: fixed; padding: 2px 6px; border-radius: 4px; background: #1e3a8a;' +
        ' color: #fff; font: 600 11px/16px -apple-system, system-ui, sans-serif;' +
        ' white-space: nowrap; }' +
        '.size { font-weight: 400; opacity: 0.8; margin-left: 6px; }' +
        '</style><div class="box"></div><div class="tag"><span class="name"></span>' +
        '<span class="size"></span></div>';
      (doc.body || doc.documentElement).appendChild(host);
    }
    const root = host.shadowRoot;
    const box = el.getBoundingClientRect();
    const width = Math.round(box.width);
    const height = Math.round(box.height);
    const frame = root.querySelector('.box');
    frame.style.left = `${box.left}px`;
    frame.style.top = `${box.top}px`;
    frame.style.width = `${box.width}px`;
    frame.style.height = `${box.height}px`;
    const label = root.querySelector('.tag');
    root.querySelector('.name').textContent = tagOf(el);
    root.querySelector('.size').textContent = `${width} × ${height}`;
    // Above the element, else inside its top edge; kept on screen.
    const top = box.top >= 22 ? box.top - 22 : Math.max(box.top, 0) + 2;
    label.style.top = `${Math.min(top, innerHeight - 20)}px`;
    label.style.left = `${Math.min(Math.max(box.left, 0), Math.max(innerWidth - 160, 0))}px`;
    return { tag: tagOf(el), width, height };
  };
  // The element, and each of its ancestors below the root, for the selector: tag, id and
  // data-testid with whether each finds it alone, and its place among its siblings of its tag.
  const describe = (el) => {
    const unique = (attr, value) => {
      try {
        return doc.querySelectorAll(`[${attr}="${CSS.escape(value)}"]`).length === 1;
      } catch (_) {
        return false;
      }
    };
    const chain = [];
    for (let node = el; node && node.nodeType === 1 && node !== doc.documentElement; node = node.parentElement) {
      const tag = tagOf(node);
      const id = node.getAttribute('id') || null;
      const testId = node.getAttribute('data-testid') || null;
      let nth = 1;
      let count = 0;
      const parent = node.parentElement;
      if (parent) {
        for (const sibling of parent.children) {
          if (sibling.tagName !== node.tagName) continue;
          count += 1;
          if (sibling === node) nth = count;
        }
      } else {
        count = 1;
      }
      chain.push({
        tag,
        id,
        idUnique: !!id && unique('id', id),
        testId,
        testIdUnique: !!testId && unique('data-testid', testId),
        nth,
        count,
      });
      // Shadow DOM: the walk stops at the shadow root.
    }
    const box = el.getBoundingClientRect();
    const sx = scrollX;
    const sy = scrollY;
    // The part on screen, for the crop.
    const left = Math.max(box.left, 0);
    const top = Math.max(box.top, 0);
    const right = Math.min(box.right, innerWidth);
    const bottom = Math.min(box.bottom, innerHeight);
    const clip = right - left >= 1 && bottom - top >= 1
      ? { x: left + sx, y: top + sy, width: right - left, height: bottom - top }
      : null;
    const text = (el.innerText || el.textContent || '').slice(0, TEXT_CAP);
    return {
      url: location.href,
      chain,
      text,
      outerHtml: (el.outerHTML || '').slice(0, HTML_CAP),
      rect: { x: box.left + sx, y: box.top + sy, width: box.width, height: box.height },
      clip,
    };
  };
  const STATE = '__otPick';
  const stop = () => {
    const state = window[STATE];
    if (state) {
      removeEventListener('mousemove', state.move, true);
      removeEventListener('mousedown', state.swallow, true);
      removeEventListener('mouseup', state.swallow, true);
      removeEventListener('click', state.click, true);
      removeEventListener('keydown', state.key, true);
      removeEventListener('pagehide', state.end, true);
      delete window[STATE];
    }
    remove();
  };
  const post = (picked) => {
    try {
      window.ipc.postMessage(JSON.stringify({ otPick: picked }));
    } catch (_) {}
  };
  switch (mode) {
    case 'hover': {
      const el = at(x, y);
      if (!el) {
        remove();
        return null;
      }
      return draw(el);
    }
    case 'pick': {
      remove();
      const el = at(x, y);
      return el ? describe(el) : null;
    }
    case 'clear':
      remove();
      return null;
    case 'listen': {
      stop();
      const swallow = (event) => {
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      const state = {
        move: (event) => {
          const el = at(event.clientX, event.clientY);
          if (el) draw(el);
          else remove();
        },
        swallow,
        click: (event) => {
          swallow(event);
          remove();
          const el = at(event.clientX, event.clientY);
          stop();
          post(el ? describe(el) : null);
        },
        key: (event) => {
          if (event.key !== 'Escape') return;
          swallow(event);
          stop();
          post(null);
        },
        end: () => stop(),
      };
      window[STATE] = state;
      addEventListener('mousemove', state.move, true);
      addEventListener('mousedown', swallow, true);
      addEventListener('mouseup', swallow, true);
      addEventListener('click', state.click, true);
      addEventListener('keydown', state.key, true);
      addEventListener('pagehide', state.end, true);
      return null;
    }
    case 'unlisten':
      stop();
      return null;
    default:
      return null;
  }
}
