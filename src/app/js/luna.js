// Luna service calls via PalmServiceBridge (what webOSTV.js wraps), with an
// HTTP fallback to service/dev-server.js when running in a desktop browser.
'use strict';

const Luna = (() => {
  const SERVICE = 'luna://com.dpp.smbexplorer.service/';
  const DEV_BRIDGE = 'http://127.0.0.1:9900/luna/';
  const hasBridge = typeof window.PalmServiceBridge !== 'undefined';
  // Keep bridges referenced until they answer, or they may be collected.
  const live = new Set();

  function toError(res) {
    const err = new Error(res.errorText || 'service call failed');
    err.code = res.errorCode;
    return err;
  }

  /** One-shot call; resolves with the response or rejects on returnValue=false. */
  function call(uri, params) {
    if (!hasBridge) {
      if (!uri.startsWith(SERVICE)) return Promise.reject(new Error('not running on webOS'));
      return fetch(DEV_BRIDGE + uri.slice(SERVICE.length), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(params || {}),
      })
        .then((r) => r.json())
        .then((res) => {
          if (res.returnValue === false) throw toError(res);
          return res;
        });
    }
    return new Promise((resolve, reject) => {
      const bridge = new window.PalmServiceBridge();
      live.add(bridge);
      bridge.onservicecallback = (msg) => {
        live.delete(bridge);
        let res;
        try {
          res = JSON.parse(msg);
        } catch (e) {
          reject(new Error('bad service response'));
          return;
        }
        if (res.returnValue === false) reject(toError(res));
        else resolve(res);
      };
      bridge.call(uri, JSON.stringify(params || {}));
    });
  }

  /** Subscription; returns a cancel function. */
  function subscribe(uri, params, onMessage) {
    if (!hasBridge) return () => {};
    const bridge = new window.PalmServiceBridge();
    live.add(bridge);
    bridge.onservicecallback = (msg) => {
      try {
        onMessage(JSON.parse(msg));
      } catch (e) {
        /* ignore malformed keep-alive frames */
      }
    };
    bridge.call(uri, JSON.stringify(Object.assign({ subscribe: true }, params)));
    return () => {
      live.delete(bridge);
      try {
        bridge.cancel();
      } catch (e) {
        /* already gone */
      }
    };
  }

  const smb = (method, params) => call(SERVICE + method, params);

  return { call, subscribe, smb, SERVICE, onWebOS: hasBridge };
})();
