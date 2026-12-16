// Region annotations on a native tab (plan 01a27bad): `(mode)`, run in the page's own world by
// the app's webview. A streamed tab needs none: the app draws its regions over the frames.
//
// - 'listen' takes the page's pointer: a left drag draws a dashed region, and its release posts
//   `{ otRegion: { url, x, y, width, height, docX, docY } }` to the app through `window.ipc`
//   (x and y in the viewport, docX and docY in the document, all in CSS pixels); a drag smaller
//   than 4 × 4 draws nothing. Esc posts `{ otRegion: null }`. A new drag replaces the last one.
// - 'keep' turns the drawn region into a numbered outline, which stays until 'unlisten'.
// - 'drop' removes the drawn region.
// - 'unlisten' removes the outlines and gives the pointer back.
//
// Every outline sits just outside its region, so a snapshot of the region leaves it out. They are
// drawn in a shadow root the page's styles do not reach, at the document's top left, so they
// scroll with the page; a new document has none.
(mode) => {
  const doc = document;
  const MARK = 'data-ot-annotate-overlay';
  const STATE = '__otAnnotate';
  const MIN = 4;
  const root = () => {
    let host = doc.querySelector(`[${MARK}]`);
    if (!host || !host.shadowRoot) {
      if (host) host.remove();
      host = doc.createElement('div');
      host.setAttribute(MARK, '');
      host.style.cssText =
        'all: initial; position: absolute; left: 0; top: 0; width: 0; height: 0;' +
        ' overflow: visible; pointer-events: none; z-index: 2147483647;';
      const shadow = host.attachShadow({ mode: 'open' });
      shadow.innerHTML =
        '<style>' +
        '.box { position: absolute; box-sizing: border-box; outline: 2px solid #3b82f6;' +
        ' outline-offset: 0; border-radius: 1px; }' +
        '.box.draft { outline-style: dashed; }' +
        '.num { position: absolute; left: -2px; top: -22px; min-width: 18px; height: 18px;' +
        ' padding: 0 5px; box-sizing: border-box; border-radius: 9px; background: #1e3a8a;' +
        ' color: #fff; font: 600 11px/18px -apple-system, system-ui, sans-serif;' +
        ' text-align: center; }' +
        '</style>';
      (doc.body || doc.documentElement).appendChild(host);
    }
    return host.shadowRoot;
  };
  const place = (box, r) => {
    box.style.left = `${r.docX}px`;
    box.style.top = `${r.docY}px`;
    box.style.width = `${r.width}px`;
    box.style.height = `${r.height}px`;
  };
  const draft = () => {
    const host = doc.querySelector(`[${MARK}]`);
    return host && host.shadowRoot ? host.shadowRoot.querySelector('.box.draft') : null;
  };
  const post = (region) => {
    try {
      window.ipc.postMessage(JSON.stringify({ otRegion: region }));
    } catch (_) {}
  };
  const stop = () => {
    const state = window[STATE];
    if (state) {
      removeEventListener('mousedown', state.down, true);
      removeEventListener('mousemove', state.move, true);
      removeEventListener('mouseup', state.up, true);
      removeEventListener('click', state.swallow, true);
      removeEventListener('keydown', state.key, true);
      removeEventListener('pagehide', state.end, true);
      delete window[STATE];
    }
    for (const old of doc.querySelectorAll(`[${MARK}]`)) old.remove();
  };
  switch (mode) {
    case 'listen': {
      stop();
      const swallow = (event) => {
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      let start = null;
      const rect = (event) => {
        const x = Math.max(Math.min(start.x, event.clientX), 0);
        const y = Math.max(Math.min(start.y, event.clientY), 0);
        const width = Math.min(Math.max(start.x, event.clientX), innerWidth) - x;
        const height = Math.min(Math.max(start.y, event.clientY), innerHeight) - y;
        return {
          url: location.href,
          x,
          y,
          width: Math.max(width, 0),
          height: Math.max(height, 0),
          docX: x + scrollX,
          docY: y + scrollY,
        };
      };
      const state = {
        swallow,
        down: (event) => {
          swallow(event);
          if (event.button !== 0) return;
          const old = draft();
          if (old) old.remove();
          start = { x: event.clientX, y: event.clientY };
        },
        move: (event) => {
          if (!start) return;
          swallow(event);
          const r = rect(event);
          let box = draft();
          if (!box) {
            box = doc.createElement('div');
            box.className = 'box draft';
            root().appendChild(box);
          }
          place(box, r);
        },
        up: (event) => {
          swallow(event);
          if (!start) return;
          const r = rect(event);
          start = null;
          const box = draft();
          if (r.width < MIN || r.height < MIN) {
            if (box) box.remove();
            return;
          }
          if (box) place(box, r);
          post(r);
        },
        key: (event) => {
          if (event.key !== 'Escape') return;
          swallow(event);
          post(null);
        },
        end: () => stop(),
      };
      window[STATE] = state;
      addEventListener('mousedown', state.down, true);
      addEventListener('mousemove', state.move, true);
      addEventListener('mouseup', state.up, true);
      addEventListener('click', swallow, true);
      addEventListener('keydown', state.key, true);
      addEventListener('pagehide', state.end, true);
      return null;
    }
    case 'keep': {
      const box = draft();
      if (box) {
        const kept = box.parentNode.querySelectorAll('.box:not(.draft)').length;
        box.className = 'box';
        const num = doc.createElement('div');
        num.className = 'num';
        num.textContent = String(kept + 1);
        box.appendChild(num);
      }
      return null;
    }
    case 'drop': {
      const box = draft();
      if (box) box.remove();
      return null;
    }
    case 'unlisten':
      stop();
      return null;
    default:
      return null;
  }
}
