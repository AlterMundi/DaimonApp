"use strict";
// The paired human's integrator stream in this page: one chronological event
// stream (Gateway client API v1 stream.events): its newest page is read once and
// followed incrementally, kept in memory and indexed by topic. A topic view is a
// pure filter over it (thread): selecting a topic draws what is held of it at
// once, and what is missing of it is read then, for that topic alone (more). The
// caller's api() keeps credentials, CSRF, timeouts and error handling; this
// module adds no timer, poller or service: the caller asks it to follow.
(function (root, factory) {
  const node = typeof module === "object" && module.exports;
  const value = factory(node ? require("./gateway-client.js") : root.GatewayClientV1);
  if (node) module.exports = value;
  else root.IntegratorStream = value;
})(typeof window !== "undefined" ? window : globalThis, ({ status: standing, UNDER_WAY }) => {
  const SCHEMA = "daimon.gateway-stream/v1";
  const PAGE = 256;
  // An event brings all its words and says how many they are (doc.chars). One
  // of a store that an earlier release wrote may have only the first 4000: the
  // history the page can read has the rest; of an original, and of what the
  // new core wrote, event.text has it.
  const TEXT_BOUND = 4000;
  // Characters, not the UTF-16 units of length: an emoji is one.
  const full = (text) => typeof text === "string" && text.length >= TEXT_BOUND && Array.from(text).length >= TEXT_BOUND;
  // What Gateway shows in a conversation on its own: a status of an original, or
  // what the new core says to one with no native thread to carry it.
  const noticed = (event) => event.source === "audit_log" && event.kind === "reply" && event.doc?.kind === "original_notice";
  const rest = ({ source, text, doc }) => (Number.isSafeInteger(doc?.chars)
    ? (doc.cut === true ? { more: false, cut: true } : { more: false })
    : source.startsWith("core_") || source === "audit_log"
    ? (doc?.cut === true || full(text) ? { more: false, cut: true } : { more: false }) : { more: full(text) });
  // The files that an event names (doc.files); file.read has their bytes.
  const FILES = 32;
  function filesOf({ doc }) {
    const files = (Array.isArray(doc?.files) ? doc.files : []).filter((file) => file && typeof file.name === "string" && file.name &&
      /^[a-f0-9]{64}$/.test(file.sha256) && Number.isSafeInteger(file.bytes) && file.bytes >= 0).slice(0, FILES);
    return files.length ? { files: files.map(({ name, media_type, bytes, sha256 }) => ({ name, media_type, bytes, sha256 })) } : {};
  }
  // Where the person wrote an original, as the Gateway names it (doc.client);
  // what came from Telegram is known by its channel.
  const CLIENTS = { telegram: "Telegram", daimonapp: "DaimonApp", "daimonapp-web": "DaimonApp web", holodeck: "Holodeck" };
  function clientOf({ doc }) {
    if (doc?.role !== "human") return {};
    const surface = doc.client?.surface ?? (String(doc.channel).startsWith("telegram:") ? "telegram" : undefined);
    return Object.hasOwn(CLIENTS, surface) ? { client: CLIENTS[surface] } : {};
  }
  // How often instructions that can still change are read again, and how many.
  const CHECK_MS = 30000, CHECKED = 128;
  // An original still waiting for its session. Others are history.
  const WAITING = new Set([...UNDER_WAY, "retained_unsent"]);
  // Phases that stay labelled after the original stopped waiting.
  const SETTLED_LABELS = new Set(["uncertain", "rejected", "cancelled", "unknown"]);
  // An original retained unsent until capacity or a usage window allows it.
  const HELD_PHASES = new Set(["retained_unsent", "retained"]);
  // Turn statuses that ended without an answer: a failure, or a Stop the
  // human asked for, which only removes the working label.
  const FAILED_TURNS = new Set(["failed"]);
  const STOPPED_TURNS = new Set(["interrupted", "cancelled"]);
  // Replies whose text is a native turn reply the selected history can read
  // again (Listen and Continue reading resolve it there on demand).
  const TURN_REPLIES = new Set(["interaction_native_messages", "interaction_results", "turns"]);
  // Visible handoffs between topics, recorded as statuses: the request a
  // topic received (an encargo), its completed request/report pair, and the
  // request a topic sent. They are messages of the topic's conversation.
  const HANDOFFS = new Set(["portable_handoff_input", "portable_report_request", "handoff_request"]);

  // "Handoff from #Caller\n\ntext" reads as "Encargo de #Caller: text" (in the
  // page's language) in the topic that received it.
  function encargo(kind, text) {
    if (kind === "handoff_request") return text;
    const match = /^Handoff from #([^\n]+)\n\n([\s\S]*)$/.exec(text);
    if (!match) return text;
    const nav = typeof navigator !== "undefined" ? navigator : undefined;
    const language = String(nav?.language || (typeof document !== "undefined" ? document.documentElement?.lang : "") || "");
    const label = /^es\b/i.test(language) ? "Encargo de" : "Request from";
    return `${label} #${match[1]}: ${match[2]}`;
  }

  // The web adapter's stream.events routes (gateway-client.js) when loaded.
  const adapter = () => (typeof window !== "undefined" ? window : globalThis).GatewayClientV1;
  const route = (direction, cursor, topic) => {
    const client = adapter();
    if (direction === "before") return client?.streamBefore ? client.streamBefore(cursor, topic) : `gateway/v1/stream?before=${cursor}` + (topic ? `&topic=${encodeURIComponent(topic)}` : "");
    return client?.stream && cursor ? client.stream(cursor) : `gateway/v1/stream?after=${cursor}`;
  };
  const unavailable = (message, status) => Object.assign(Error(message), { status });

  // Match Telecodex's visible answer: only a trailing Coverage declaration is
  // metadata (dashboard/session_view.py _conversation_answer).
  function visibleAnswer(text) {
    if (typeof text !== "string") return "";
    const start = "<daimon-result>", end = "</daimon-result>";
    const visible = text.replace(/\s+$/, "");
    if (!visible.endsWith(end)) return text;
    const at = visible.lastIndexOf("\n" + start);
    let body, raw;
    if (at >= 0) { body = visible.slice(0, at); raw = visible.slice(at + 1 + start.length); }
    else if (visible.startsWith(start)) { body = ""; raw = visible.slice(start.length); }
    else return text;
    let fields;
    try { fields = JSON.parse(raw.slice(0, -end.length)); } catch { return text; }
    const keys = fields && typeof fields === "object" && !Array.isArray(fields) ? Object.keys(fields) : [];
    if (!keys.includes("requests") || !keys.includes("covered") ||
        keys.some((key) => !["requests", "covered", "completed", "deferred"].includes(key)) ||
        keys.some((key) => !Array.isArray(fields[key]) || fields[key].some((item) => typeof item !== "string")))
      return text;
    return body.replace(/\s+$/, "");
  }

  // The whole text of a message whose event cuts it (event.text), as it is shown.
  async function whole(api, item) {
    const page = await api(adapter()?.text ? adapter().text(item.seq) : `gateway/v1/stream/${item.seq}/text`);
    if (page?.schema !== SCHEMA || page.seq !== item.seq || typeof page.text !== "string") throw unavailable("Message unavailable");
    return item.role === "assistant" && !item.sent ? visibleAnswer(page.text) : page.text;
  }
  // What a cut message shows below its text: that it is cut, and the button that
  // reads the rest. read() is that whole text, for whoever else needs it.
  // current(): whether the message is still in the view that began the read.
  // One that ends later says nothing to the view that took its place.
  function cutControl(item, { api, make, show, current, denied }) {
    const cut = `This ${item.role === "user" ? "message" : "answer"} is cut here.`;
    const note = make("p", cut, "note"), more = make("button", "Continue reading");
    let known;
    const read = () => known ||= whole(api, item).catch((error) => { known = undefined; throw error; });
    more.type = "button";
    more.setAttribute("aria-label", "Read the whole message");
    note.setAttribute("role", "status");
    more.addEventListener("click", async () => {
      if (more.disabled) return;
      more.disabled = true;
      try {
        const text = await read();
        if (!current()) return;
        show(text);
        note.hidden = more.hidden = true;
      } catch (error) {
        if (!current()) return;
        if (error?.status === 401 || error?.status === 403) denied(error);
        note.textContent = error?.status === 410 ? cut + " The rest cannot be read here yet." : cut + " The rest could not be read. Try again.";
      } finally { more.disabled = false; }
    });
    return { note, more, read };
  }

  const key = (value) => (value === undefined || value === null ? undefined : String(value));

  // The original's identity as the Conversation knows it (web original ID or
  // telegram:<update_id>), used to settle a local preview.
  function inputId(event, doc) {
    if (event.source === "conversation_inputs") return key(doc.input_id ?? event.key);
    if (doc.channel === "conversation" && typeof doc.event_id === "string") return doc.event_id;
    if (typeof doc.channel === "string" && doc.channel.startsWith("telegram:") && Number.isSafeInteger(doc.update_id))
      return "telegram:" + doc.update_id;
    return undefined;
  }

  // Whether a status can still change. It can without a new event: the stream
  // records each phase once.
  const SETTLED = new Set(["accepted", "carried", "rejected", "cancelled"]);
  const unsettled = (now) => !SETTLED.has(now.status);

  // Who wrote an original that is not the person's: another being over Matrix,
  // by the start of its reference, a member of the tribe that nobody named, or
  // somebody that a microphone heard: where, when and who it seems to be.
  function from(doc) {
    if (doc.role !== "peer") return undefined;
    if (doc.heard) {
      const { place, microphone, at, seems, sure, cap } = doc.heard;
      const time = new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      const who = seems ? ` · seems ${seems}${Number.isFinite(sure) ? ` (${Math.round(sure * 100)}%)` : ""}` : "";
      const kept = cap?.past ? ` · kept: past the limit of ${cap.hour} an hour and ${cap.day} a day` : "";
      return `Heard in ${place} (${microphone}) · ${time}${who}${kept}`;
    }
    const ref = typeof doc.author === "string" && doc.author.startsWith("dm:being:") ? doc.author.split(":").pop() : "";
    return ref ? `A peer · ${ref.slice(0, 8)}` : "A member of the tribe";
  }

  // One topic's conversation from its stream events (seq order): human and
  // peer originals and replies in capture order, each original before the
  // reply of its turn, statuses as the original's delivery phase, and only
  // originals that still wait last. Authored originals (goal rounds, session
  // returns) and statuses are not messages.
  //
  // The events are the history: what was natively accepted, how turns ended and
  // the replies. Where an instruction stands now (its status and the turn it is
  // bound to) comes only from instructions, as the provider says it. What comes later in the topic
  // decides the place of an original with an instruction, never its status.
  function thread(events, instructions = new Map()) {
    const items = [], originals = new Map(), byUpdate = new Map(), byTurn = new Map(), turnStatus = new Map(), replyTurns = new Set(), saidTurns = new Set(), results = new Set(), handoffTurns = new Set(), unheard = new Set();
    let lastReply = 0, lastAck;
    const doc = (event) => (event.doc && typeof event.doc === "object" ? event.doc : {});
    for (const event of events) {
      if (event.kind !== "original") continue;
      const d = doc(event);
      if (d.role !== "human" && d.role !== "peer") continue;
      const text = typeof event.text === "string" ? event.text : "";
      const files = filesOf(event);
      // Said by voice in the app: its words come with a later phase of it.
      const heard = !text.trim() && event.source === "conversation_inputs" && d.voice === true;
      if (!text.trim() && !files.files && !heard) continue;
      const item = { id: "stream:" + event.seq, seq: event.seq, stream: true, source: event.source, kind: "message",
        role: "user", text, timestamp: event.at, ...clientOf(event), ...rest(event), ...files };
      if (heard) unheard.add(item);
      // The new core records each original's own answered status: it alone
      // completes it (daimon-entry app_stream).
      if (event.source === "core_originals") item.core = true;
      item.from = from(d);
      // What a peer wrote over Matrix, by the id of its message: the same one that
      // Gateway presents. What it came to is not told: nothing waits for it here.
      if (item.core && item.from && key(d.message_id)) item.matrix_event = key(d.message_id);
      const id = inputId(event, d);
      if (id) item.input_id = id;
      originals.set(key(d.input_id ?? event.key), item);
      if (key(d.update_id)) byUpdate.set(key(d.update_id), item);
      items.push(item);
    }
    for (const event of events) {
      const d = doc(event);
      if (event.kind === "status") {
        // A conversation the new core serves records the same phases and
        // turn statuses under its own sources (daimon-entry app_stream).
        if (event.source === "interaction_instructions" || event.source === "core_originals") {
          // One that Gateway shows itself (said by voice, or sent on to this
          // topic) is known by what the app or Gateway calls it.
          const original = originals.get(key(d.input_id)) ?? (event.source === "core_originals"
            ? originals.get(key(d.event_id)) ?? (d.instruction && [...originals.values()].find((item) => item.instruction === key(d.instruction))) : undefined);
          if (!original) continue;
          // From here on the new core says what becomes of it.
          if (event.source === "core_originals") original.core = true;
          if (d.native_accepted === true) { original.native_accepted = true; original.accepted_turn = key(d.local_turn); continue; }
          if (event.source === "core_originals" && d.published === true) original.published = true;
          if (event.source === "interaction_instructions") original.instruction = key(d.instruction);
          else if (typeof d.phase === "string") original.phase = d.phase;
          if (key(d.local_turn)) original.turn = key(d.local_turn);
        } else if (event.source === "native_input_receipts" || event.source === "conversation_inputs") {
          // Native acceptance: the harness has the original and prepares its reply.
          const original = event.source === "native_input_receipts" ? byUpdate.get(key(d.update_id)) : originals.get(key(d.input_id));
          if (original && event.source === "conversation_inputs" && typeof d.phase === "string") {
            // The Conversation original's own phase and turn: a refused turn's
            // original may be retained and taken up again by a later turn.
            original.input_phase = d.phase;
            // The whole of a long one is read by the event that has the words.
            if (unheard.has(original) && typeof event.text === "string" && event.text.trim())
              Object.assign(original, { seq: event.seq, text: event.text, ...rest(event) });
            if (key(d.local_turn) && d.phase !== "steering") original.turn = key(d.local_turn);
          }
          if (original && (d.native_accepted === true || d.phase === "accepted")) {
            original.accepted_turn = key(d.local_turn);
            original.native_accepted = true;
            original.turn ??= original.accepted_turn;
          }
        } else if (event.source === "turns" || event.source === "core_turns") {
          const turn = key(d.local_turn);
          if (turn && typeof d.status === "string") turnStatus.set(turn, d.status);
        } else if (event.source === "topic_publications" && d.kind === "handoff_acknowledgement") {
          const text = typeof event.text === "string" ? event.text : "";
          if (!text.trim()) continue;
          lastAck = { id: "stream:" + event.seq, seq: event.seq, stream: true, source: event.source, kind: "message",
            role: "assistant", text, timestamp: event.at, handoff_acknowledgement: true, publication: key(d.publication),
            more: full(text) };
          items.push(lastAck);
        } else if (event.source === "topic_publications" && HANDOFFS.has(d.kind)) {
          const raw = typeof event.text === "string" ? event.text : "";
          if (!raw.trim()) continue;
          // The completed pair repeats the encargo already shown while it ran.
          const turn = key(d.local_turn);
          if (d.kind === "portable_report_request" && turn && handoffTurns.has(turn)) continue;
          if (d.kind === "portable_handoff_input" && turn) handoffTurns.add(turn);
          items.push({ id: "stream:" + event.seq, seq: event.seq, stream: true, source: event.source, kind: "message",
            role: "assistant", text: encargo(d.kind, raw), timestamp: event.at, handoff: true, handoff_kind: d.kind,
            publication: key(d.publication), more: full(raw) });
        }
        continue;
      }
      if (event.kind !== "reply" || d.internal === true) continue;
      // A selected portable report repeats the result reply it publishes.
      if (event.source === "topic_publications" && d.kind === "portable_report" && results.has(key(d.source))) continue;
      // What it sent over Matrix is no answer of a model: its words are all of its message.
      const files = filesOf(event), said = d.sent === "matrix" ? String(event.text ?? "") : visibleAnswer(event.text);
      // A file that the daimon sends has its name as its text: the file says it.
      const text = (d.kind === "file" || d.kind === "original_notice") && files.files?.some((file) => file.name === said.trim()) ? "" : said;
      if (!text.trim() && !files.files) continue;
      const item = { id: "stream:" + event.seq, seq: event.seq, stream: true, source: event.source, kind: "message",
        role: "assistant", text, timestamp: event.at, ...rest(event), ...files };
      // What the daimon said in the new core is heard from its own event.
      // Not what it said for another conversation, for another being or on its own rounds.
      // What was read aloud where a microphone heard the question can be heard here too, if asked for.
      if (text.trim() && (!d.asked_by || d.asked_by.kind === "heard") && (event.source === "core_deliveries" ? d.kind === "answer" || d.kind === "progress" : noticed(event))) item.spoken = true;
      const turn = key(d.local_turn);
      // A core notice (a quota refusal, a stop) answers nothing: only an
      // answer completes its turn's originals.
      const answers = event.source !== "core_deliveries" || d.kind === "answer" || d.kind === "file";
      if (turn && event.source !== "topic_publications" && answers) { item.turn = turn; replyTurns.add(turn); }
      // What a turn of the new core says while it runs answers nothing yet.
      if (turn && event.source === "core_deliveries" && d.kind === "progress") saidTurns.add(turn);
      // The item under which Gateway presents this same delivery, if it does.
      if (event.source === "core_deliveries" && d.conversation && d.delivery) item.native_item = `newcore:${d.conversation}:${d.delivery}`;
      if (d.console === true) item.console = true;
      // What the daimon sent over Matrix, as its echo says: no answer here. To whom, its words say.
      if (d.sent === "matrix") item.sent = true;
      if (TURN_REPLIES.has(event.source)) {
        item.turn_reply = true;
        if (typeof d.item === "string" && d.item) item.result_item = d.item;
      }
      if (d.result !== undefined && d.result !== null) results.add(key(d.result));
      // Only this engine can carry an unsent original into a later turn.
      if (event.source !== "core_deliveries") lastReply = Math.max(lastReply, event.seq);
      items.push(item);
    }
    if (lastAck) lastAck.latest_acknowledgement = true;
    for (const original of originals.values()) {
      const now = instructions.get(original.instruction);
      if (original.instruction && !original.core) original.phase = now && standing(now);
      // Only an original without an instruction keeps the turn and the phase of
      // its history, and is told as answered by a later reply: nothing else says it.
      if (original.instruction && !original.core) {
        original.turn = key(now?.local_turn);
        original.input_phase = undefined;
        // An acceptance in a turn it is no longer bound to is past.
        if (original.accepted_turn !== original.turn) original.native_accepted = false;
      }
      if (original.turn !== undefined && !byTurn.has(original.turn)) byTurn.set(original.turn, []);
      byTurn.get(original.turn)?.push(original);
      const phase = original.phase, turn = original.turn;
      // It was sent, by the new core or in a later packet: what answers it is
      // not told here.
      const sent = phase === "taken" || phase === "carried";
      const running = turn !== undefined && turnStatus.get(turn) === "running";
      if (original.matrix_event) continue;
      if (original.core) {
        // Completion is this original's own publication receipt, never a
        // later reply, a shared turn or a notice; nothing else clears its
        // pending work.
        const published = original.published === true;
        const waiting = !published && (WAITING.has(phase) || (running && (phase === "accepted" || phase === "uncertain")));
        original.pending = waiting;
        if (phase && (waiting || SETTLED_LABELS.has(phase))) original.portable_phase = phase;
        if (phase === "uncertain" && !waiting) original.unconfirmed = true;
        if (original.role === "user" && !original.unconfirmed && !SETTLED_LABELS.has(phase)) {
          const status = turn !== undefined ? turnStatus.get(turn) : undefined;
          original.receipt = published ? "done"
            : HELD_PHASES.has(phase) ? "held"
            : FAILED_TURNS.has(status) ? "failed"
            : STOPPED_TURNS.has(status) ? undefined
            : original.native_accepted || phase === "received" || running ? "working" : "received";
        }
        continue;
      }
      let waiting = WAITING.has(phase) || (running && (phase === "accepted" || phase === "uncertain"));
      if (turn !== undefined && replyTurns.has(turn)) waiting = false;
      // What still waits comes last, except an unsent original the
      // conversation left behind: it keeps its place and its label.
      original.pending = waiting && !(phase === "retained_unsent" && lastReply > original.seq);
      if (phase && (waiting || SETTLED_LABELS.has(phase))) original.portable_phase = phase;
      if (phase === "uncertain" && !waiting) original.unconfirmed = true;
      // The visible lifecycle of a human original, as its Telegram reactions:
      // received by the Gateway, natively accepted (the model is preparing its
      // reply), then done once answered, failed when its turn ended without an
      // answer, or held while retained unsent for capacity or a usage limit.
      const answered = turn !== undefined ? replyTurns.has(turn) : !original.instruction && !waiting && lastReply > original.seq;
      if (original.role === "user" && !original.unconfirmed && !SETTLED_LABELS.has(phase)) {
        const status = turn !== undefined ? turnStatus.get(turn) : undefined;
        original.receipt = sent ? "received"
          : answered ? "done"
          : HELD_PHASES.has(phase) || HELD_PHASES.has(original.input_phase) ? "held"
          : FAILED_TURNS.has(status) ? "failed"
          : STOPPED_TURNS.has(status) ? undefined
          : original.native_accepted || phase === "received" || (running && phase === "accepted") ? "working" : "received";
      }
    }
    // Capture order, except that a turn's reply follows the originals of that
    // turn (a steer recorded later still precedes its answer) and originals
    // that still wait come last.
    const order = new Map();
    for (const item of items) {
      let at = item.seq;
      if (item.role === "assistant" && item.turn !== undefined)
        for (const original of byTurn.get(item.turn) || []) if (!original.pending) at = Math.max(at, original.seq + 0.5);
      // One whose turn already says something waits in its place: what is said follows it.
      order.set(item, item.pending && !saidTurns.has(item.turn) ? Number.MAX_SAFE_INTEGER : at);
    }
    // What was said by voice is a message here once the new core has it.
    return items.filter((item) => !unheard.has(item) || (item.core && item.text))
      .sort((a, b) => order.get(a) - order.get(b) || a.seq - b.seq);
  }

  // In-memory per-topic index of the owner's stream. Pages are read with the
  // caller's api(): initial() reads the newest page of all topics, follow() what
  // was recorded since the last read, and more(topic) the page of one topic
  // before what is held of it, which nothing but that topic's view asks for.
  function create({ api, maxFollowPages = 16,
    visible = () => typeof document === "undefined" || !document.hidden } = {}) {
    const topics = new Map(), listeners = new Set();
    let first = 0, last = 0, earlier = false, paging = 0, state = "idle", generation = 0, failedAt = 0, permanent = false;
    let loading, following, failure, early;
    // One status per instruction, replaced by each read that names it unless
    // that read started before the one it has, and the topic that shows it. The unsettled ones are read again now and then, the
    // longest unread first.
    const instructions = new Map(), shownIn = new Map(), open = new Set();
    let checkedAt = 0, reads = 0;
    function observe(named, changed, at) {
      for (const [id, told] of Object.entries(named || {})) {
        const known = instructions.get(id);
        const now = known?.at > at ? known : { ...told, at };
        instructions.set(id, now);
        const topic = shownIn.get(id);
        if (topic === undefined) continue;
        open.delete(id);
        if (unsettled(now)) open.add(id);
        if (known?.status === now.status && known.local_turn === now.local_turn) continue;
        index(topic).version++;
        changed.add(topic);
      }
      return changed;
    }
    function index(topic) {
      let entry = topics.get(topic);
      if (!entry) { entry = { from: undefined, earlier: undefined, paging: undefined, failure: undefined, head: [], tail: [], flat: [], dirty: false, version: 0, thread: undefined, threadVersion: -1 }; topics.set(topic, entry); }
      return entry;
    }
    function valid(page) {
      if (!page || page.schema !== SCHEMA || !Array.isArray(page.items) || page.items.length > PAGE ||
          !Number.isSafeInteger(page.after) || typeof page.more !== "boolean")
        throw unavailable("Integrator stream unavailable");
      let previous = 0;
      for (const event of page.items) {
        if (!event || !Number.isSafeInteger(event.seq) || event.seq <= previous) throw unavailable("Integrator stream out of order");
        previous = event.seq;
      }
      return page;
    }
    // Earlier pages extend each topic's head, later pages its tail.
    function ingest({ items, instructions: named, at }, direction) {
      const changed = new Set();
      for (const event of items)
        if (event.source === "interaction_instructions" && typeof event.topic === "string" && event.doc?.instruction)
          shownIn.set(event.doc.instruction, event.topic);
      if (direction === "before") {
        for (let i = items.length - 1; i >= 0; i--) {
          const event = items[i];
          if (typeof event.topic === "string") { const entry = index(event.topic); entry.head.push(event); entry.dirty = true; changed.add(event.topic); }
        }
        if (items.length) last = Math.max(last, items.at(-1).seq);
      } else {
        for (const event of items) {
          if (event.seq <= last) continue;
          if (typeof event.topic === "string") { const entry = index(event.topic); entry.tail.push(event); entry.dirty = true; changed.add(event.topic); }
          last = event.seq;
          if (!first) first = event.seq;
        }
      }
      for (const topic of changed) index(topic).version++;
      observe(named, changed, at);
      if (changed.size) for (const listener of listeners) listener(changed);
      return changed;
    }
    async function read(direction, cursor, owned, topic) {
      const at = ++reads, page = valid(await api(route(direction, cursor, topic)));
      if (owned !== generation) throw unavailable("Integrator stream reset");
      if (direction === "before" && !Object.hasOwn(page, "earlier")) throw unavailable("Integrator stream cannot read earlier events", 501);
      return { ...page, at };
    }
    // Every topic is held from the newest page on, and from its own earlier
    // pages once they are read.
    const hasEarlier = (topic) => state === "ready" && (topics.get(topic)?.earlier ?? earlier);
    function more(topic) {
      if (!hasEarlier(topic)) return Promise.resolve(false);
      const entry = index(topic), owned = generation;
      if (entry.paging) return entry.paging;
      paging++;
      return entry.paging = (async () => {
        try {
          const before = entry.from ?? first, page = await read("before", before, owned, topic);
          if (page.topic !== topic || page.items.some((event) => event.topic !== topic || event.seq >= before))
            throw unavailable("Integrator stream cannot read one topic", 501);
          entry.failure = undefined;
          entry.earlier = page.earlier === true && page.items.length > 0;
          if (page.items.length) entry.from = page.items[0].seq;
          ingest(page, "before");
          return true;
        } catch (error) { entry.failure = error; return false; }
        finally { entry.paging = undefined; if (owned === generation) paging--; }
      })();
    }
    function initial() {
      if (loading) return loading;
      const owned = generation;
      state = "loading";
      loading = (async () => {
        try {
          const page = await read("before", 0, owned);
          earlier = page.earlier === true && page.items.length > 0;
          first = page.items[0]?.seq ?? 0;
          ingest(page, "before");
          state = "ready";
          failure = undefined;
          checkedAt = Date.now();
          for (const listener of listeners) listener(new Set());
        } catch (error) {
          if (owned === generation) {
            state = "unavailable";
            failedAt = Date.now();
            failure = error;
            // A Gateway or dashboard without the stream, or a refused grant,
            // keeps the per-topic reads; a transient failure may be retried.
            permanent = [401, 403, 404, 405, 501].includes(error?.status) || error?.status === undefined && !!error?.message?.startsWith?.("Integrator stream");
          }
          return false;
        }
        return true;
      })();
      return loading;
    }
    async function check(owned) {
      const changed = new Set();
      if (!open.size || !visible() || Date.now() - checkedAt < CHECK_MS) return changed;
      checkedAt = Date.now();
      const asked = [...open].slice(0, CHECKED), at = ++reads;
      const page = await api("gateway/v1/stream?instructions=" + asked.join(","));
      if (owned !== generation || page?.schema !== SCHEMA) return changed;
      // What is no longer told stands as it was last read.
      for (const id of asked) open.delete(id);
      observe(page.instructions, changed, at);
      if (changed.size) for (const listener of listeners) listener(changed);
      return changed;
    }
    function follow() {
      // What is said while the first page is read may not be in it.
      if (state === "loading") {
        const owned = generation;
        return early ||= loading.then(() => {
          if (owned !== generation) return new Set();
          early = undefined;
          return follow();
        });
      }
      if (state !== "ready") return Promise.resolve(new Set());
      if (following) { following.again = true; return following.promise; }
      const owned = generation, flight = { again: false };
      flight.promise = (async () => {
        const changed = new Set();
        try {
          do {
            flight.again = false;
            for (let n = 0; n < maxFollowPages; n++) {
              const page = await read("after", last, owned);
              for (const topic of ingest(page, "after")) changed.add(topic);
              if (!page.more) break;
            }
            for (const topic of await check(owned)) changed.add(topic);
          } while (flight.again && owned === generation);
          if (owned === generation) failure = undefined;
        } catch (error) { if (owned === generation) failure = error; /* The next follow reads again from the same cursor. */ }
        finally { if (following === flight) following = undefined; }
        return changed;
      })();
      following = flight;
      return flight.promise;
    }
    function events(topic) {
      const entry = topics.get(topic);
      if (!entry) return [];
      if (entry.dirty) {
        entry.flat = entry.head.length ? entry.head.slice().reverse().concat(entry.tail) : entry.tail.slice();
        entry.dirty = false;
      }
      return entry.flat;
    }
    function topicThread(topic) {
      const entry = topics.get(topic);
      if (!entry) return [];
      if (entry.threadVersion !== entry.version) { entry.thread = thread(events(topic), instructions); entry.threadVersion = entry.version; }
      return entry.thread;
    }
    // The latest messages of one topic that the integrating conversation's own
    // reads do not have: what the new core wrote there (what was said in
    // Telegram, or in the app of a being without it), and what Gateway shows there on
    // its own. With them the originals that Gateway shows and the new core only says
    // the state of (one said by voice): their card takes it from here.
    // Read back from the newest event, so a long history costs nothing,
    // and in the order it was recorded: what still waits is not the newest.
    function core(topic, count) {
      const all = events(topic), found = [], followed = new Set();
      const own = (event) => event.source !== "conversation_inputs" || followed.has(key(event.doc?.input_id) ?? event.key);
      let messages = 0;
      for (let at = all.length - 1; at >= 0 && messages < count; at--) {
        const event = all[at];
        if (!event.source.startsWith("core_") && !noticed(event) && event.source !== "conversation_inputs") continue;
        if (event.source === "core_originals" && key(event.doc?.event_id)) followed.add(key(event.doc.event_id));
        found.push(event);
        if (event.kind !== "status" && own(event)) messages++;
      }
      return thread(found.reverse().filter(own)).sort((a, b) => a.seq - b.seq);
    }
    function reset() {
      generation++;
      topics.clear();
      instructions.clear();
      shownIn.clear();
      open.clear();
      checkedAt = 0;
      first = last = paging = 0;
      earlier = false;
      state = "idle";
      loading = following = failure = early = undefined;
    }
    return {
      initial, follow, more, hasEarlier, events, core, thread: topicThread, reset, ingest,
      subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
      get state() { return state; },
      get reading() { return state === "loading" || !!following || paging > 0; },
      // Why the last read did not end, unless it never will.
      get failure() { return state === "unavailable" && permanent ? undefined : failure; },
      // Why the last read of one topic's earlier events did not end.
      failureIn(topic) { return topics.get(topic)?.failure; },
      // A transient first-page failure may be read again after 30 s.
      get retryable() { return state === "unavailable" && !permanent && Date.now() - failedAt >= 30000; },
      get last() { return last; },
    };
  }

  return Object.freeze({ create, thread, visibleAnswer, whole, cutControl, encargo, TEXT_BOUND, PAGE });
});
