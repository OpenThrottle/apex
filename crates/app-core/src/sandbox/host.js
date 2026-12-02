// The host page's relay (`sandbox::host_page`), for a native web view that hosts one sandboxed
// frame (the SwiftUI app's WKWebView). The frame talks to its parent with `postMessage`, as it does
// inside the Dioxus app; this relays what the frame sends to the native `ot` handler, sizes the frame
// to its content, and hands the native side `otDeliver` to answer the frame.
(() => {
  'use strict';
  const frame = document.getElementById('ot-frame');
  const native = window.webkit.messageHandlers.ot;
  window.addEventListener('message', (event) => {
    if (event.source !== frame.contentWindow) return;
    const message = event.data;
    if (
      message &&
      message.method === 'ui/notifications/size-changed' &&
      message.params &&
      Number.isFinite(message.params.height)
    ) {
      frame.style.height = `${Math.max(0, Math.ceil(message.params.height))}px`;
    }
    try {
      native.postMessage(JSON.stringify(message));
    } catch (_) {
      // Not JSON: nothing the host understands.
    }
  });
  window.otDeliver = (json) => {
    frame.contentWindow.postMessage(JSON.parse(json), '*');
  };
})();
