// The sandbox prelude: the first script of every sandboxed document (`sandbox.rs`), so it runs
// before any of the content's own. It takes away what the web view would otherwise hand the
// content, routes links through the host, and reports the content's height.
(() => {
  'use strict';
  const post = (message) => {
    try {
      window.parent.postMessage(message, '*');
    } catch (_) {
      // A detached frame has no parent to tell.
    }
  };

  // 1. The host's native bridges. A web view's message handlers (WebKit's
  //    `webkit.messageHandlers`, which the Dioxus app's own page talks through, and WebView2's
  //    `chrome.webview`) are reachable from every frame in it, sandboxed or not. Take them away
  //    before the content runs: every handler's `postMessage` becomes a no-op in this realm, and
  //    the globals read as undefined.
  try {
    const handlers = window.webkit && window.webkit.messageHandlers;
    for (const name of ['ipc', 'ot']) {
      const handler = handlers && handlers[name];
      if (handler) {
        Object.defineProperty(Object.getPrototypeOf(handler), 'postMessage', {
          value() {},
          writable: false,
          configurable: false,
        });
        break;
      }
    }
  } catch (_) {
    // No WebKit handlers here.
  }
  // WebRTC talks to STUN and TURN servers, which no policy covers.
  for (const name of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'WebTransport']) {
    try {
      Object.defineProperty(window, name, { value: undefined, configurable: false });
    } catch (_) {
      // Not in this engine.
    }
  }
  for (const name of ['webkit', 'chrome', 'ipc', '__TAURI_IPC__']) {
    try {
      Object.defineProperty(window, name, {
        get: () => undefined,
        set: () => {},
        configurable: false,
      });
    } catch (_) {
      // Not configurable in this engine: the handlers above are already silenced.
    }
  }

  // 2. Nested frames. A new frame is a new realm, with the native bridges back in it. The host
  //    renames frame elements in the markup before it gets here; this removes any a script tries
  //    to insert, before the insertion returns, so no script ever holds the new frame's window.
  const FRAMES = 'iframe,frame,frameset,object,embed,portal,fencedframe,link';
  // Closed shadow roots are invisible to `shadowRoot`: `attachShadow` records every root here.
  const shadows = new WeakMap();
  const sweep = (root) => {
    if (!root || typeof root.querySelectorAll !== 'function') return;
    if (root.nodeType === 1 && root.matches(FRAMES)) {
      root.remove();
      return;
    }
    for (const frame of root.querySelectorAll(FRAMES)) frame.remove();
    const inner = [root, ...root.querySelectorAll('*')]
      .map((el) => shadows.get(el))
      .filter(Boolean);
    for (const shadow of inner) sweep(shadow);
  };
  // A node handed to an insertion is swept before it goes in.
  const guardNodes = (proto, name) => {
    const original = proto && proto[name];
    if (typeof original !== 'function') return;
    Object.defineProperty(proto, name, {
      value: function (...args) {
        for (const arg of args) sweep(arg);
        return original.apply(this, args);
      },
      writable: false,
      configurable: false,
    });
  };
  // Markup parsed into place is swept where it landed, before the call returns.
  const landing = (target) => target.parentNode || target;
  const guardMarkup = (proto, name) => {
    const original = proto && proto[name];
    if (typeof original !== 'function') return;
    Object.defineProperty(proto, name, {
      value: function (...args) {
        const where = landing(this);
        const result = original.apply(this, args);
        sweep(where);
        return result;
      },
      writable: false,
      configurable: false,
    });
  };
  const guardSetter = (proto, name) => {
    const descriptor = proto && Object.getOwnPropertyDescriptor(proto, name);
    if (!descriptor || !descriptor.set) return;
    Object.defineProperty(proto, name, {
      get: descriptor.get,
      set: function (value) {
        const where = name === 'outerHTML' ? landing(this) : this;
        descriptor.set.call(this, value);
        sweep(where);
      },
      configurable: false,
    });
  };
  for (const name of ['appendChild', 'insertBefore', 'replaceChild']) {
    guardNodes(Node.prototype, name);
  }
  for (const proto of [Element.prototype, Document.prototype, DocumentFragment.prototype]) {
    for (const name of ['append', 'prepend', 'replaceChildren', 'moveBefore']) {
      guardNodes(proto, name);
    }
  }
  for (const proto of [Element.prototype, CharacterData.prototype, DocumentType.prototype]) {
    for (const name of ['after', 'before', 'replaceWith']) guardNodes(proto, name);
  }
  guardNodes(Element.prototype, 'insertAdjacentElement');
  guardNodes(Range.prototype, 'insertNode');
  guardNodes(Range.prototype, 'surroundContents');
  for (const name of ['insertAdjacentHTML', 'setHTMLUnsafe', 'setHTML']) {
    guardMarkup(Element.prototype, name);
  }
  for (const name of ['setHTMLUnsafe', 'setHTML']) guardMarkup(ShadowRoot.prototype, name);
  guardMarkup(Document.prototype, 'execCommand');
  guardSetter(Element.prototype, 'innerHTML');
  guardSetter(Element.prototype, 'outerHTML');
  guardSetter(ShadowRoot.prototype, 'innerHTML');
  const attachShadow = Element.prototype.attachShadow;
  Object.defineProperty(Element.prototype, 'attachShadow', {
    value: function (init) {
      const root = attachShadow.call(this, init);
      shadows.set(this, root);
      return root;
    },
    writable: false,
    configurable: false,
  });
  // `document.write` after the parse would replace this document, prelude and all.
  for (const name of ['write', 'writeln', 'open']) {
    Object.defineProperty(Document.prototype, name, {
      value() {},
      writable: false,
      configurable: false,
    });
  }

  // 3. Links. The frame may not navigate (the host's `frame-src` refuses it, and the sandbox
  //    refuses popups and the top window): a link becomes a request to the host, which asks the
  //    user before it opens anything. The sandbox refuses downloads too: an `<a download>` of a
  //    `data:` URL becomes a request to save the file, which the host also asks about first.
  let linkId = 0;
  document.addEventListener(
    'click',
    (event) => {
      const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
      if (!link) return;
      const href = link.getAttribute('href') || '';
      event.preventDefault();
      if (href.startsWith('#')) {
        const target = document.getElementById(decodeURIComponent(href.slice(1)));
        if (target) target.scrollIntoView();
        return;
      }
      linkId += 1;
      if (link.hasAttribute('download') && href.startsWith('data:')) {
        post({
          jsonrpc: '2.0',
          id: `ot-link-${linkId}`,
          method: 'ui/download-file',
          params: { filename: link.getAttribute('download') || 'download', url: href },
        });
        return;
      }
      post({
        jsonrpc: '2.0',
        id: `ot-link-${linkId}`,
        method: 'ui/open-link',
        params: { url: link.href },
      });
    },
    true,
  );

  // 4. Height. The host sizes the frame to its content, so the transcript scrolls, not the frame.
  let reported = -1;
  const report = () => {
    const height = Math.ceil(document.documentElement.getBoundingClientRect().height);
    if (height === reported) return;
    reported = height;
    post({ jsonrpc: '2.0', method: 'ui/notifications/size-changed', params: { height } });
  };
  new ResizeObserver(report).observe(document.documentElement);
  addEventListener('load', report);

  // 5. Escape. A key pressed in the frame never reaches the host's page, where Escape closes full
  //    screen: pass on an Escape the content did not handle itself.
  addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !event.defaultPrevented) {
      post({ jsonrpc: '2.0', method: 'openthrottle/escape' });
    }
  });
})();
