// The render check's listener (`render/webkit.rs`), injected at document start into every frame of
// the off-screen web view, so it runs before the sandbox prelude and the content.
//
// In the host page it reports requests the page's own policy refused (a frame navigating away) to
// the native `ot` handler. In the sandboxed frame it records console errors, uncaught errors,
// resources that failed to load and requests the policy refused, then, once the page has loaded
// and its scripts had a moment to draw, posts them to the host page as one
// `openthrottle/render-report` message, which the host page relays to the native side.
(() => {
  'use strict';
  const describe = (event) =>
    `${event.effectiveDirective || event.violatedDirective} refused ${event.blockedURI || 'inline content'}`;

  if (window === window.top) {
    const handlers = window.webkit && window.webkit.messageHandlers;
    const native = handlers && handlers.ot;
    if (!native) return;
    const send = native.postMessage.bind(native);
    document.addEventListener('securitypolicyviolation', (event) => {
      send(JSON.stringify({ method: 'openthrottle/render-blocked', params: { blocked: [describe(event)] } }));
    });
    return;
  }

  const parent = window.parent;
  const toHost = parent.postMessage.bind(parent);
  const errors = [];
  const blocked = [];
  const text = (value) => {
    if (value instanceof Error) return `${value.name}: ${value.message}`;
    if (typeof value === 'string') return value;
    try {
      return JSON.stringify(value);
    } catch (_) {
      return String(value);
    }
  };
  const consoleError = console.error;
  console.error = function (...args) {
    errors.push(args.map(text).join(' '));
    return consoleError.apply(this, args);
  };
  addEventListener(
    'error',
    (event) => {
      const target = event.target;
      if (target && target !== window && target.localName) {
        const url = target.currentSrc || target.src || target.href || '';
        errors.push(`<${target.localName}> failed to load ${url}`.trim());
        return;
      }
      const where = event.lineno ? ` (line ${event.lineno}:${event.colno})` : '';
      const message = event.message || text(event.error);
      // WebKit hides an uncaught error's details from a sandboxed frame.
      errors.push(
        message === 'Script error.' && !event.lineno
          ? 'An uncaught script error (the sandbox hides its details: catch it and console.error it to see them)'
          : `${message}${where}`,
      );
    },
    true,
  );
  addEventListener('unhandledrejection', (event) => {
    errors.push(`Unhandled promise rejection: ${text(event.reason)}`);
  });
  document.addEventListener('securitypolicyviolation', (event) => blocked.push(describe(event)));

  // Timers, not animation frames: a web view that is never on screen gets no animation frames.
  addEventListener('load', async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    for (const element of document.querySelectorAll('*')) {
      if (element.localName.startsWith('ot-blocked-')) {
        blocked.push(`<${element.localName.slice('ot-blocked-'.length)}> removed (no frames, objects or embeds)`);
      }
    }
    const height = Math.ceil(document.documentElement.getBoundingClientRect().height);
    toHost({ jsonrpc: '2.0', method: 'openthrottle/render-report', params: { height, errors, blocked } }, '*');
  });
})();
