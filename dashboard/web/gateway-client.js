"use strict";
// Web adapter for the HTTP binding of Gateway client API v1. It names the
// versioned original routes; the caller's existing api() keeps credentials,
// CSRF, timeouts and error handling. An uncertain submission is resolved by
// reading its receipt, never by submitting again.
(function (root, factory) {
  const value = factory();
  if (typeof module === "object" && module.exports) module.exports = value;
  else root.GatewayClientV1 = value;
})(typeof window !== "undefined" ? window : globalThis, () => {
  const ORIGINALS = "gateway/v1/originals";
  const original = (id) => `${ORIGINALS}/${encodeURIComponent(id)}`;
  // Operation -> [method, route relative to api/]. Mirrors the server descriptor.
  const routes = Object.freeze({
    "original.list": Object.freeze(["GET", ORIGINALS]),
    "original.submit": Object.freeze(["POST", ORIGINALS]),
    "original.receipt": Object.freeze(["GET", ORIGINALS + "/{original}"]),
    "original.trace": Object.freeze(["GET", ORIGINALS + "/{original}/trace"]),
    "original.updates": Object.freeze(["GET", ORIGINALS + "/{original}/updates"]),
    "topic.history": Object.freeze(["GET", "gateway/v1/topics/{topic}/history"]),
    "topic.events": Object.freeze(["GET", "gateway/v1/topics/{topic}/events"]),
    "stream.events": Object.freeze(["GET", "gateway/v1/stream"]),
  });
  // The client surface this page writes from, with a coarse device class.
  // The same page hosted in Holodeck is Holodeck; a spoken original is voice.
  // It is context for the daimon ("From: DaimonApp web (phone)"), not authority.
  function client(kind) {
    const doc = typeof document !== "undefined" ? document.documentElement : undefined;
    const hosted = !!doc?.dataset?.surfaceParent;
    const surface = kind === "voice" ? "voice" : hosted ? "holodeck" : "daimonapp-web";
    const media = (query) => typeof matchMedia === "function" && matchMedia(query).matches;
    const width = typeof screen === "object" && screen ? Math.min(screen.width || 0, screen.height || 0) : 0;
    let device;
    if (width && media("(pointer: coarse)")) device = width < 600 ? "phone" : "tablet";
    else if (width) device = "desktop";
    return device ? { surface, device } : { surface };
  }
  return Object.freeze({
    api: 1,
    routes,
    client,
    // original.list; without a window it is the newest page.
    list(window) {
      if (!window) return ORIGINALS;
      return `${ORIGINALS}?before=${window.before}&direction=${window.direction}${window.draft ? "&draft=text" : ""}`;
    },
    submit: () => ORIGINALS,
    receipt: original,
    trace: (id) => original(id) + "/trace",
    updates: (id) => original(id) + "/updates",
    // stream.events: the owner's integrator stream after a sequence.
    stream: (after) => "gateway/v1/stream" + (after ? `?after=${Number(after)}` : ""),
    // stream.events, additive: the latest events before a sequence (0: newest).
    streamBefore: (before) => `gateway/v1/stream?before=${Number(before) || 0}`,
  });
});
