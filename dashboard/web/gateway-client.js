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
    "event.text": Object.freeze(["GET", "gateway/v1/stream/{seq}/text"]),
    "file.read": Object.freeze(["GET", "gateway/v1/stream/{seq}/files/{sha256}"]),
  });
  // The words of instructionStatus in the contract.
  const STATUSES = Object.freeze(["taken", "carried", "received", "queued", "submitting", "steering", "retained_unsent",
    "accepted", "uncertain", "rejected", "cancelled"]);
  // Those of an original on its way to its session or being worked on there.
  // One held unsent is not: only capacity or the person moves it.
  const UNDER_WAY = Object.freeze(["received", "queued", "submitting", "steering"]);
  // The status every place shows for an original: what the provider says of its
  // instruction. Its route's own phase is read here only, and only while no
  // read has named that instruction. A word this page does not know is unknown.
  function status(now, route) {
    if (now) return STATUSES.includes(now.status) ? now.status : "unknown";
    return route?.transport_phase ?? route?.phase;
  }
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
    STATUSES,
    UNDER_WAY,
    status,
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
    // event.text: the whole text of an event whose doc says cut.
    text: (seq) => `gateway/v1/stream/${Number(seq)}/text`,
    // file.read: one of the doc.files of an event.
    file: (seq, sha256) => `gateway/v1/stream/${Number(seq)}/files/${encodeURIComponent(sha256)}`,
    // stream.events, additive: the latest events before a sequence (0: newest).
    // With a topic, only that topic's.
    streamBefore: (before, topic) => `gateway/v1/stream?before=${Number(before) || 0}` + (topic ? `&topic=${encodeURIComponent(topic)}` : ""),
  });
});
