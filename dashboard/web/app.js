let heartbeatView;
"use strict";
const $ = (selector) => document.querySelector(selector);
const monitorOnly = new URL(location.href).searchParams.get('view') === 'monitor';
const standaloneConversation = new URL(location.href).searchParams.get('view') === 'conversation' && (new URL(location.href).searchParams.get('client') === 'standalone' || !window.Telegram?.WebApp?.initData);
const deviceMode = monitorOnly || standaloneConversation;
const tg = deviceMode ? undefined : window.Telegram?.WebApp;
let deviceAuthorization;
let sharedConversationConnected = false;
let sharedSignInAction, sharedAccessRead;
async function sharedAccess() {
  if(sharedAccessRead)return sharedAccessRead;
  sharedAccessRead=(async()=>{
    const response=await fetch("api/interaction/access",{credentials:"same-origin",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(10000)});
    if(!response.ok)throw Object.assign(Error("Conversation access unavailable"),{status:response.status});
    const access=await response.json();
    csrf=access.csrf;return access;
  })();
  try{return await sharedAccessRead;}finally{sharedAccessRead=undefined;}
}
let snapshot,
  csrf,
  filter = "attention",
  refreshing = false,
  timer,
  authenticated = false,
  sessionToken,
  pendingNonce,
  controlIntent;
let conversationMode = false;
const acknowledgmentRequests = new Map();
let alertTrailOpened = false, alertRecordOpened = false;
let conversationAlertsRead, conversationAlertsAgain=false, conversationAlertsDenied=false, conversationAlertsGeneration=0, lastConversationAlerts;
const statuses = {
  active: "Working",
  idle: "Idle",
  notLoaded: "Not loaded",
  unknown: "Unavailable",
  systemError: "Native error",
};
const el = (tag, text, cls) => {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (cls) node.className = cls;
  return node;
};
const bytes = (n) => {
  if (n === null || n === undefined) return "Unavailable";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < 4) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
};
const elapsed = (n) =>
  n === null || n === undefined
    ? ""
    : n < 60
      ? `${n}s`
      : `${Math.floor(n / 60)}m ${n % 60}s`;
function recoveryLabel(value) {
  if (!value) return "";
  const labels = {waiting:"Waiting to retry",claimed:"Preparing continuation",submitted:"Native submission unconfirmed",
    acknowledged:"Continuation accepted",uncertain:"Outcome unknown; automatic replay held",partial:"Partial outcome; automatic replay held",
    returned:"Native result retained",native_completed:"Native continuation completed",failed_again:"Provider failure observed",
    superseded:"Retired by later direction or authority",disabled:"Disabled",interrupted:"Interrupted",rejected:"Native control rejected"};
  const label = labels[value.state];
  if (!label) return "";
  const availability = value.enabled === true ? "" : value.enabled === false ? "Disabled · retained " : "Availability unknown · retained ";
  const next = value.enabled === true && value.state === "waiting" && Number.isSafeInteger(value.next_attempt_at)
    ? ` · next check in ${elapsed(Math.max(0, Math.ceil(value.next_attempt_at-Date.now()/1000)))}` : "";
  return `Goal recovery · ${availability}${label}${next}`;
}
function authorizationHeaders() {
  if(deviceMode){
    if(sharedConversationConnected)return {};
    if(standaloneConversation && document.documentElement.dataset.sharedAuth==='true')throw Error('Sign in to your conversation');
    if(!deviceAuthorization)throw new Error(monitorOnly ? 'Open a current monitor credential' : 'Open your conversation access file');
    return {Authorization:deviceAuthorization};
  }
  return sessionToken ? {Authorization:'Bearer '+sessionToken} : {};
}
async function api(route, body) {
  const controller = new AbortController();
  const timeout = setTimeout(
    () => controller.abort(),
    // Preview synthesis owns a thirty-second provider attempt plus bounded
    // process cleanup. Other writes keep their existing timeout and no retry.
    route === "interaction/avatars/voice/previews" && body?.action === "render"
      ? 45000 : route === "resume" ? 30000 : 20000,
  );
  try {
    const headers = body
      ? { "Content-Type": "application/json", "X-Dashboard-CSRF": csrf || "" }
      : {};
    if(monitorOnly && body)throw new Error('This monitor is read-only');
    if(deviceMode && !route.startsWith('interaction') && !route.startsWith('gateway/v1/'))throw new Error('This access is limited to your conversation');
    if(route!=="session")Object.assign(headers,authorizationHeaders());
    // A reply revision and offset identify a read, with no work submission.
    const sourceRead = !body && route.startsWith("interaction/part?");
    const sourceDelays=[350,1000,2500];
    let sharedVerified=false,sourceAttempts=0,bodyRetried=false;
    async function retrySourceRead() {
      if(!sourceRead || controller.signal.aborted || sourceAttempts>=sourceDelays.length)return false;
      await new Promise(resolve=>setTimeout(resolve,sourceDelays[sourceAttempts++]));
      return !controller.signal.aborted;
    }
    for (;;) {
      let response;
      try {
        response = await fetch(`api/${route}`, {
          signal: controller.signal,
          method: body ? "POST" : "GET",
          credentials: "same-origin",
          headers,
          body: body ? JSON.stringify(body) : undefined,
        });
      } catch (cause) {
        if(cause.name==="TypeError" && await retrySourceRead())continue;
        if(sourceRead && cause.name==="TypeError")throw new Error("Couldn't load this message. Try reading again.");
        throw cause;
      }
      // Revalidate only the existing shared session. Never repeat a write or
      // treat a resource failure as proof that the browser cookie has expired.
      if(response.status===401 && !body && !sharedVerified && sharedConversationConnected){
        try{await sharedAccess();sharedVerified=true;continue;}catch(_){/* Retain the original rejection. */}
      }
      if(sourceRead && [502,503,504].includes(response.status)){
        await response.body?.cancel().catch(()=>{});
        if(await retrySourceRead())continue;
        throw Object.assign(new Error("Couldn't load this message. Try reading again."),{status:response.status});
      }
      let value;
      try { value = await response.json(); }
      catch (cause) {
        if(response.ok && !bodyRetried && ["SyntaxError","TypeError"].includes(cause.name) && await retrySourceRead()){
          bodyRetried=true;
          continue;
        }
        const error = new Error(sourceRead
          ? "Couldn't load this message. Try reading again."
          : "Server response unavailable. Check current state before retrying.");
        error.status = response.status;
        throw error;
      }
      if (!response.ok) {
        const error = new Error(value.detail || "Request unavailable");
        error.status = response.status===401 && sharedVerified ? 503 : response.status;
        if(sharedVerified && response.status===401)error.message="This observation is unavailable; your sign-in is still valid.";
        if(value.code==="visual_reselection"&&value.submission_attempted===false)error.visualReselection=true;
        if(value.code==="not_submitted"&&value.submission_attempted===false)error.notSubmitted=String(value.reason||"");
        throw error;
      }
      return value;
    }
  } catch (e) {
    if (controller.signal.aborted)
      throw new Error(route === "session"
        ? "Connection timed out. Close and reopen Sessions"
        : "Request timed out. Refresh to check current state");
    throw e;
  } finally {
    clearTimeout(timeout);
  }
}
function metric(label, value, detail, target = "#metrics") {
  const box = el("div", undefined, "metric");
  box.append(
    el("div", label, "metric-label"),
    el("div", value, "metric-value"),
  );
  if (detail) box.append(el("div", detail, "metric-detail"));
  if (target) $(target).append(box);
  return box;
}
function host(data) {
  $("#metrics").replaceChildren();
  metric(
    "CPU",
    data.cpu_percent === null ? "Sampling…" : `${data.cpu_percent}%`,
    `${data.cpu_count || "?"} logical CPUs`,
  );
  metric(
    "Memory",
    data.memory_total
      ? bytes(data.memory_total - data.memory_available)
      : "Unavailable",
    `${bytes(data.memory_available)} available / ${bytes(data.memory_total)}`,
  );
  for (const disk of data.storage || [])
    metric(
      disk.label,
      disk.unavailable ? "Unavailable" : `${bytes(disk.available)} free`,
      disk.total ? `${bytes(disk.total)} total` : null,
    );
  metric(
    "Network ↓",
    data.network_rx_per_second === null
      ? "Sampling…"
      : `${bytes(data.network_rx_per_second)}/s`,
    "Aggregate interfaces",
  );
  metric(
    "Network ↑",
    data.network_tx_per_second === null
      ? "Sampling…"
      : `${bytes(data.network_tx_per_second)}/s`,
    "Includes virtual links",
  );
  const ram =
    data.memory_total && data.memory_available !== undefined
      ? `${Math.round(100 * (1 - data.memory_available / data.memory_total))}%`
      : "?";
  const cpu = data.cpu_percent == null ? "Sampling…" : `${data.cpu_percent}%`;
  const disks = (data.storage || [])
    .map((d) => `${d.label} ${d.unavailable ? "?" : bytes(d.available)} free`)
    .join(" · ");
  const rate = (n) => (n == null ? "?" : `${bytes(n)}/s`);
  $("#host-summary").textContent =
    `CPU ${cpu} · RAM ${ram} · ${disks} · ↓ ${rate(data.network_rx_per_second)} ↑ ${rate(data.network_tx_per_second)}`;
  $("#host").hidden = false;
}
function tree(children, parent) {
  const list = el("ul", undefined, "children");
  for (const child of children.filter((c) => c.parent_id === parent)) {
    const item = el(
      "li",
      `${child.title} · ${statuses[child.status] || child.status}`,
    );
    const nested = tree(children, child.id);
    if (nested.children.length) item.append(nested);
    list.append(item);
  }
  return list;
}
function sessions() {
  const target = $("#sessions");
  const expanded = new Set(
    [...target.querySelectorAll("details[open]")].map(
      (node) => node.dataset.session,
    ),
  );
  const position = target.scrollTop;
  target.replaceChildren();
  const rows = [...snapshot.sessions]
    .sort(
      (a, b) =>
        Number(b.status === "active") - Number(a.status === "active") ||
        Number(b.goal_state === "known") - Number(a.goal_state === "known"),
    )
    .filter(
      (s) =>
        filter === "all" ||
        s.status === "active" ||
        ["unknown", "systemError"].includes(s.status) ||
        s.bridge_busy ||
        s.goal_state === "known" ||
        s.children.some((c) => c.status === "active"),
    );
  $("#count").textContent = `${rows.length} / ${snapshot.sessions.length}`;
  document.querySelector('[data-filter="all"]').textContent =
    `All (${snapshot.sessions.length})`;
  if (!rows.length)
    target.append(
      el(
        "p",
        "No active sessions or retained goals. Choose All to see idle conversations.",
      ),
    );
  for (const s of rows) {
    const card = el(
      "details",
      undefined,
      `session ${s.status === "active" ? "active" : ""}`,
    );
    card.dataset.session = s.id;
    card.open = expanded.has(s.id);
    const head = el("summary", undefined, "session-head");
    head.append(
      el("span", s.title, "session-title"),
      el(
        "span",
        [statuses[s.status] || s.status, elapsed(s.elapsed_seconds)]
          .filter(Boolean)
          .join(" · "),
        "badge",
      ),
    );
    head.title = s.title;
    if (s.goal) head.append(el("span", `Goal · ${s.goal.status}`, "goal-chip"));
    if (s.goal_recovery?.enabled === true && ["waiting","claimed","submitted","uncertain","partial"].includes(s.goal_recovery.state))
      head.append(el("span", "Recovery pending", "goal-chip"));
    const activeChildren = s.children.filter(
      (child) => child.status === "active",
    ).length;
    if (activeChildren)
      head.append(el("span", `${activeChildren} active`, "child-chip"));
    card.append(head);
    card.append(el("h3", s.title, "full-title"));
    let meta = elapsed(s.elapsed_seconds);
    if (s.tools_active) meta += ` · ${s.tools_active} tool call(s)`;
    if (s.bridge_busy && s.status !== "active")
      meta += " · Bridge turn in progress";
    if (meta) card.append(el("p", meta, "session-meta"));
    if (s.goal) {
      card.append(
        el("div", `Goal · ${s.goal.status}`, "goal-label"),
        el("p", s.goal.objective, "session-goal"),
      );
    } else if (s.goal_state === "unavailable")
      card.append(el("p", "Goal metadata unavailable", "session-meta"));
    if (recoveryLabel(s.goal_recovery)) card.append(el("p", recoveryLabel(s.goal_recovery), "session-meta"));
    if (s.children.length) {
      const detail = el("details");
      detail.dataset.session = `${s.id}:children`;
      detail.open = expanded.has(`${s.id}:children`);
      detail.append(
        el(
          "summary",
          `${s.children.length} subagent(s) · ${s.children.filter((c) => c.status === "active").length} working`,
        ),
        tree(s.children, s.native_id),
      );
      if (s.children_state === "partial")
        detail.append(
          el(
            "p",
            "Partial tree · some children were not observed",
            "session-meta",
          ),
        );
      card.append(detail);
    } else if (s.children_state === "unavailable")
      card.append(el("p", "Subagent metadata unavailable", "session-meta"));
    if (s.topic_url) {
      const link = el(
        "a",
        s.topic_link_scope === "bot_chat"
          ? "Open bot chat"
          : "Open conversation",
      );
      link.href = s.topic_url;
      link.addEventListener("click", (e) => {
        if (tg?.openTelegramLink) {
          e.preventDefault();
          tg.openTelegramLink(link.href);
        }
      });
      card.append(link);
    }
    target.append(card);
  }
  target.scrollTop = position;
}
function receipt(op) {
  $("#receipt").replaceChildren();
  if (op.state === "no_operation") return;
  $("#receipt").append(el("p", `Stop · ${op.state}`));
  if (op.operation) $("#receipt").append(el("p", op.operation, "session-meta"));
  if (op.detail) $("#receipt").append(el("p", op.detail));
  const counts = {};
  for (const target of op.targets || [])
    counts[target.state] = (counts[target.state] || 0) + 1;
  for (const [state, count] of Object.entries(counts))
    $("#receipt").append(el("p", `${count} ${state}`));
}
const isStale = () => !snapshot || Date.now() / 1000 - snapshot.observed_at > 30;
// Offered only where it works now, as the Gateway says: an earlier one says
// nothing, and neither does a read that failed or an old one.
function offerStop(op) {
  $("#stop-all").hidden = op?.global_stop !== true || isStale();
  $("#stop-one").hidden = !$("#stop-all").hidden;
  if (op?.stop_in_app === true)
    $("#stop-all").textContent = "Send /stop all in the conversation. To go on before its time, /resume all.";
}
// Nothing here stops everything: only the person's message `/stop all` does, in
// Telegram, or in the conversation of a daimon that has no Telegram.
// The button resumes what a Stop of an earlier release left stopped.
function controlButton(op, stale, count) {
  if (["resumed", "resumed_with_failures", "released", "superseded"].includes(op.state))
    pendingNonce = undefined;
  $("#resume").hidden = !["stopped", "resuming"].includes(op.state);
  $("#resume").textContent = op.state === "resuming" ? "Resuming…" : "Resume owned sessions";
  $("#resume").disabled = op.state !== "stopped" || !op.operation || stale || !count
    || pendingNonce !== undefined;
}
function alerts(data) {
  const section = $("#operations");
  if (!data || data.state === "not_configured") {
    section.hidden = true;
    if(data?.read_only && conversationMode){
      section.hidden=false;$("#incidents").replaceChildren();
      $("#operations-summary").textContent="Operational alerts";
      $("#alerts-state").textContent="Alerts are not configured for this receiver.";
    }
    return;
  }
  section.hidden = false;
  const openIncidents = (data.incidents || []).filter((i) => i.projection.processing_state === "open");
  const open = openIncidents.length;
  // What concerns the person is decided once, by the receiver: the same that Telegram tells them.
  const person = data.person || {state:"unknown", alerts:[]};
  const mine = person.alerts;
  section.dataset.attention = String(mine.length > 0);
  holdAlerts(person);
  if (!conversationMode && !alertTrailOpened && mine.length > 0) { section.open = true; alertTrailOpened = true; }
  $("#operations-summary").textContent = `${data.attention?.symbol ? data.attention.symbol + " " : ""}Alerts · `
    + (mine.length ? `${mine.length} for you` : person.state === "known" ? "nothing for you" : "not known now");
  $("#alerts-state").textContent = data.state === "unavailable"
    ? "Alert service unavailable. Processing and delivery cannot be confirmed."
    : data.state === "stale" ? "Showing an older observation. Refresh before acting."
    : data.observer_state === "unobserved" ? "Worker observation has not been established."
    : data.observer_state === "degraded" ? "Observation requires attention. Check source and observer freshness."
    : "Observation route current. Processing and delivery are independent.";
  if (data.deliveries_behind_since)
    $("#alerts-state").textContent += " Not every notice that waits was looked at yet, since "
      + new Date(data.deliveries_behind_since * 1000).toLocaleString(undefined, {timeZoneName:"short"}) + ".";
  const explanations = {
    unauthorized: "Alert service credential needs attention.",
    forbidden: "Alert service grant needs attention.",
    credential_binding_changed: "Alert credentials changed; operator requalification is required.",
    receiving_bot_unconfirmed: "The receiving bot has not been verified.",
    local_capacity_exceeded: "The delivery journal is full; reconcile retained attempts.",
  };
  if (data.state === "unavailable" && explanations[data.error])
    $("#alerts-state").textContent += " " + explanations[data.error];
  const shown = $("#incidents"); shown.replaceChildren();
  for (const alert of mine) {
    const item = el("article", undefined, "incident incident--open");
    item.dataset.forPerson = "true";
    const since = el("time", new Date(alert.since * 1000).toLocaleString(undefined, {timeZoneName:"short"}));
    since.setAttribute("datetime", new Date(alert.since * 1000).toISOString());
    const dates = el("p", "Since ", "note incident-dates"); dates.append(since);
    item.append(el("h3", alert.title), el("p", alert.meaning), el("p", alert.next), dates);
    shown.append(item);
  }
  if (conversationMode) {
    $("#alerts-state").textContent = person.state === "known" ? "" : "It cannot be known now whether something is wrong.";
    return;
  }
  // The technical record, for whoever operates: closed, and without a count that asks for attention.
  const target = el("details", undefined, "incident-record");
  target.open = alertRecordOpened;
  target.addEventListener("toggle", () => { alertRecordOpened = target.open; });
  target.append(el("summary", "Technical record")); shown.append(target);
  // Resolved incidents leave the human's view entirely; their record stays in the service.
  for (const incident of openIncidents) {
    const p = incident.projection;
    const acknowledged = incident.acknowledgments.length > 0;
    const item = el("article", undefined, "incident incident--open");
    item.dataset.processingState = p.processing_state;
    item.dataset.acknowledgment = acknowledged ? "acknowledged" : "unacknowledged";
    const badges = el("div", undefined, "incident-status");
    badges.append(el("span", "! Open", "incident-badge incident-badge--open"),
      el("span", acknowledged ? "Acknowledged" : "Unacknowledged", "incident-badge"));
    // Legacy HMK producer IDs remain valid after the DMK project rename.
    const source = /^(hmk|dmk)-/.test(p.producer_id) ? "DMK (Memory)" : p.producer_id;
    const trailSymbol = !acknowledged ? ({critical:"🔴",error:"🔴",warning:"🟠",info:"🔵"}[p.severity] || "") : "";
    item.append(badges, el("h3", `${trailSymbol ? trailSymbol + " " : ""}${source} · ${p.phase}`),
      el("p", `Reported by: ${p.producer_id} · Resource: ${p.resource_ref || "Unspecified"}`, "note"),
      el("p", p.summary), el("p", p.action));
    const dates = el("p", undefined, "note incident-dates");
    const appendDate = (label, seconds) => {
      const date = new Date(seconds * 1000);
      if (!Number.isSafeInteger(seconds) || seconds < 0 || !Number.isFinite(date.getTime())) return false;
      const stamp = el("time", date.toLocaleString(undefined, {timeZoneName:"short"}));
      stamp.setAttribute("datetime", date.toISOString());
      stamp.title = date.toISOString();
      dates.append(el("span", `${dates.children.length ? " · " : ""}${label}: `), stamp);
      return true;
    };
    // source_at is immutable incident provenance; receipt/poll times are not emission dates.
    if (!appendDate("Issued", p.source_at)) dates.append(el("span", "Issue date unavailable"));
    if (p.updated_at !== p.source_at) appendDate("Updated", p.updated_at);
    item.append(dates);
    // A withheld notice was deliberately not sent to the human (transient or handled by the daimon).
    const withheld = new Set((data.local_deliveries || []).filter((d) => d.outcome === "withheld").map((d) => d.delivery_id));
    const deliveries = incident.deliveries.map((d) => withheld.has(d.delivery_id) ? "withheld" : d.state).join(", ") || "No receiving route configured";
    item.append(el("p", `Observation ${incident.freshness} · Delivery: ${deliveries}`, "note"));
    if (incident.acknowledgments.length) item.append(el("p", "Acknowledged. Producer recovery remains separate.", "note"));
    else if (!conversationMode && data.read_only !== true) {
      const button = el("button", "Acknowledge");
      const requestKey = `${p.producer_id}/${p.incident_id}`;
      button.disabled = data.state !== "available";
      button.addEventListener("click", async () => {
        if (!acknowledgmentRequests.has(requestKey)) acknowledgmentRequests.set(requestKey, crypto.randomUUID());
        const requestId = acknowledgmentRequests.get(requestKey); button.disabled = true;
        const modeGeneration = conversationAlertsGeneration;
        try {
          await api("alerts/acknowledge", {producer_id:p.producer_id, incident_id:p.incident_id, request_id:requestId});
          if (conversationMode || modeGeneration !== conversationAlertsGeneration) return;
          button.textContent = "Acknowledged";
          // The receiver already counts it. What is here may be older than what came meanwhile; while
          // the next reading comes, what was seen is not shown as if it still waited.
          if (stillAsks(p)) alerts(lastAlerts = unknownAlerts(lastAlerts));
          await sessionAlerts();
        } catch (e) {
          if (conversationMode || modeGeneration !== conversationAlertsGeneration) return;
          $("#alerts-state").textContent = e.message; button.disabled = false;
        }
      });
      item.append(button);
    }
    target.append(item);
  }
  if (!open && data.state === "available") target.append(el("p", "No open incidents reported in this receiving scope."));
  if (data.truncated) target.append(el("p", "Partial view: more incidents exist in this receiving scope.", "note"));
  const uncertain = (data.local_deliveries || []).filter((d) =>
    ["uncertain", "failed"].includes(d.outcome) || d.state === "claim_unconfirmed").length;
  if (uncertain) target.append(el("p", `${uncertain} recent delivery attempt(s) failed or unconfirmed. No automatic resend.`, "note"));
}
// What was wrong and cannot be read now is not known: no card, number or symbol of before stays.
const unknownAlerts = (before) => ({...before, state:"unavailable", person:{state:"unknown", alerts:[]},
  attention:{symbol:"⚪"}});
/** Whether what is shown in Sessions still tells the person of this one. */
const stillAsks = (p) => (lastAlerts?.incidents || []).some((i) => i.person_alert
  && i.projection.producer_id === p.producer_id && i.projection.incident_id === p.incident_id);
let alertsAsked = 0, lastAlerts, alertsHeld;
/** An answer holds for `valid_for` seconds, counted from when it was asked for: one that comes later than that is not now. */
function datedAlerts(data, asked) {
  const person = data.person;
  if (person?.state !== "known" || !Number.isFinite(person.valid_for)) return data;
  const until = asked + person.valid_for * 1000;
  return until > Date.now() ? {...data, person:{...person, until}} : unknownAlerts(data);
}
/** When it does not hold any more it is not shown as if it did, whatever the next reading takes. */
function holdAlerts(person) {
  clearTimeout(alertsHeld); alertsHeld = undefined;
  if (person.until === undefined) return;
  alertsHeld = setTimeout(() => {
    if (conversationMode) unknownConversationAlerts(); else alerts(unknownAlerts(lastAlerts));
    if (document.hidden) return; // it is read when it is seen again
    void (conversationMode ? refreshConversationAlerts() : sessionAlerts());
  }, Math.max(0, person.until - Date.now()));
}
/** The alerts of Sessions. Only the last one that was asked for is shown, whichever comes first. */
function sessionAlerts() {
  const asked = ++alertsAsked, at = Date.now();
  const current = () => asked === alertsAsked && !conversationMode;
  return api("alerts").then((data) => {
    if (!current()) return;
    csrf = data.csrf; lastAlerts = datedAlerts(data, at);
    alerts(lastAlerts);
  }).catch(() => {
    if (!current()) return;
    alerts(unknownAlerts(lastAlerts));
  });
}
function closeConversationAlerts() {
  const section=$("#operations");section.open=false;
  $("#conversation-alerts-toggle").setAttribute("aria-expanded","false");
}
function clearConversationAlerts() {
  heartbeatView?.reset();
  clearTimeout(alertsHeld);alertsHeld=undefined;
  conversationAlertsGeneration++;conversationAlertsRead=undefined;conversationAlertsAgain=false;conversationAlertsDenied=false;lastConversationAlerts=undefined;
  closeConversationAlerts();delete $("#operations").dataset.conversationOverlay;$("#operations").hidden=true;
  $("#conversation-alerts-toggle").hidden=true;$("#conversation-alerts-close").hidden=true;
  $("#incidents").replaceChildren();$("#alerts-state").textContent="";$("#operations-summary").textContent="Operational alerts";
}
function unknownConversationAlerts() {
  const button=$("#conversation-alerts-toggle");button.hidden=false;button.dataset.level="unknown";button.textContent="⚪";
  button.title="Alerts unavailable";button.setAttribute("aria-label","Open alerts · unavailable");
  alerts({...unknownAlerts(lastConversationAlerts),read_only:true});
  $("#conversation-alerts-close").hidden=false;
}
async function refreshConversationAlerts() {
  if(!authenticated || !conversationMode || monitorOnly || conversationAlertsDenied)return;
  if(conversationAlertsRead){conversationAlertsAgain=true;return conversationAlertsRead;}
  const generation=conversationAlertsGeneration;
  const current=()=>generation===conversationAlertsGeneration && authenticated && conversationMode;
  const asked=Date.now();
  const operation=api("interaction/alerts").then(data=>{
    if(!current())return;
    const attention=data.attention;
    if(attention?.schema!=="telecodex.alert-attention/v1" || !["clear","info","warning","error","unknown"].includes(attention.level)
      || !Number.isSafeInteger(attention.count) || attention.count<0 || typeof attention.symbol!=="string")throw Error("Alert projection unavailable");
    const dated=datedAlerts(data,asked);
    lastConversationAlerts={...dated,read_only:true};
    if(dated!==data && dated.person.state==="unknown"){unknownConversationAlerts();return;}
    alerts(lastConversationAlerts);
    const button=$("#conversation-alerts-toggle");button.hidden=attention.level==="clear";
    button.dataset.level=attention.level;button.textContent=attention.symbol;
    const label=`Open alerts · ${attention.level}${attention.count ? " · "+attention.count+" for you" : ""}`;
    button.title=label;button.setAttribute("aria-label",label);
    $("#conversation-alerts-close").hidden=false;
  }).catch(error=>{
    if(!current())return;
    if(error.status===403){clearConversationAlerts();conversationAlertsDenied=true;return;}
    if(error.status===401){clearConversationAlerts();authenticated=false;conversationView?.unauthenticated?.();sharedSignInAction?.();return;}
    // A failed optional read does not stop speech or lose the conversation draft.
    unknownConversationAlerts();
  }).finally(()=>{
    if(conversationAlertsRead!==operation)return;
    conversationAlertsRead=undefined;
    if(conversationAlertsAgain && current()){conversationAlertsAgain=false;void refreshConversationAlerts();}
  });
  conversationAlertsRead=operation;return operation;
}
function render() {
  csrf = snapshot.csrf;
  $("#provider").textContent = snapshot.provider;
  const stale = isStale();
  $("#freshness").textContent =
    `${stale ? "Stale · " : ""}${new Date(snapshot.observed_at * 1000).toLocaleTimeString("es-AR", { timeZone: "America/Argentina/Buenos_Aires", hour: "2-digit", minute: "2-digit", hourCycle: "h23" })} AR`;
  $("#feedback").textContent = stale
    ? "Showing an older observation. Refresh to check current work."
    : "";
  const working = snapshot.sessions.filter((s) => s.status === "active").length;
  const goals = snapshot.sessions.filter(
    (s) => s.goal_state === "known",
  ).length;
  const children = snapshot.sessions
    .flatMap((s) => s.children)
    .filter((child) => child.status === "active").length;
  $("#overview").textContent =
    `${working} working · ${goals} goals · ${children} active subagents`;
  host(snapshot.host);
  sessions();
  $("#work").hidden = $("#control").hidden = false;
  $("#confirm-scope").textContent =
    `${snapshot.sessions.length} owned conversation(s) on ${snapshot.provider}. Filters do not change this.`;
  offerStop(snapshot.stop);
  controlButton(snapshot.stop, stale, snapshot.sessions.length);
  receipt(snapshot.stop);
}
function traffic(data) {
  $("#traffic").hidden = data.state === "not_configured";
  if (data.state === "not_configured") return;
  const available = ["available", "degraded"].includes(data.state) && data.totals;
  if (!available) {
    $("#traffic-summary").textContent = `Bot traffic · ${data.state === "checking" ? "checking" : "unavailable"}`;
    $("#traffic-status").textContent = "Capture is not currently observable. Traffic and Telegram recovery cannot be confirmed.";
    $("#traffic").dataset.attention = "true";
    for (const id of ["traffic-metrics", "traffic-chart", "traffic-sources", "traffic-topics"]) $(`#${id}`).replaceChildren();
    $("#traffic-coverage").textContent = "No current statistics available.";
    return;
  }
  const cooldown = data.cooldown || {state:"unknown", methods:[]};
  const blocked = ["active", "awaiting_recovery"].includes(cooldown.state);
  $("#traffic").dataset.attention = String(blocked || cooldown.state === "unknown" || !data.meter_healthy || data.dropped_records > 0 || (data.failed_methods || []).length > 0 || data.alerts_state === "unavailable");
  $("#traffic-summary").textContent = `Bot traffic · ${Math.round(data.requests_last_5m / 5)}/min (5m)${blocked ? " · Telegram limited" : ""}`;
  const until = cooldown.until ? new Date(cooldown.until * 1000).toLocaleString() : "not reported";
  $("#traffic-status").textContent = !data.meter_healthy ? "Collector unavailable; showing retained journal data."
    : cooldown.state === "active" ? `Telegram rejected ${cooldown.methods.join(", ")}. Retry deadline: ${until}.`
    : cooldown.state === "awaiting_recovery" ? `Waiting for successful ${cooldown.methods.join(", ")} after the last rejection. The retry deadline alone does not confirm recovery.`
    : cooldown.state !== "none" ? "Capture active, but nothing looks at it now: whether Telegram limits this bot is not known."
    : "Capture active. No unrecovered rate limit observed in this capture.";
  if ((data.failed_methods || []).length) $("#traffic-status").textContent += ` Repeated API failures: ${data.failed_methods.join(", ")}.`;
  if (data.alerts_state === "unavailable" || data.alerts_state === "backlog")
    $("#traffic-status").textContent += " Alert publication is unconfirmed; retained incidents will be reconciled.";
  const trafficMetric = (label, value) => metric(label, String(value), undefined, null);
  $("#traffic-metrics").replaceChildren(trafficMetric("Attempts · 24h", data.totals.requests), trafficMetric("Telegram limits · 24h", data.totals.rate_limited),
    trafficMetric("Deferred locally · 24h", data.totals.deferred_local || 0),
    trafficMetric("Body volume · 24h", `${((data.totals.request_bytes + data.totals.response_bytes) / 1024).toFixed(1)} KiB`), trafficMetric("API failures · 24h", data.totals.failures || 0), trafficMetric("Dropped records", data.dropped_records));
  const byMinute = new Map(data.minutes.map((m) => [m.at, m]));
  const current = Math.floor(data.observed_at / 60) * 60;
  const minutes = Array.from({length:60}, (_, i) => byMinute.get(current - (59-i)*60) || {at:current-(59-i)*60,requests:0,rate_limited:0});
  const peak = Math.max(0, ...minutes.map((m) => m.requests));
  $("#traffic-chart").setAttribute("aria-label", `Requests per minute; peak ${peak}. ${data.totals.rate_limited} rate limits in 24 hours. Empty time before capture is unobserved.`);
  $("#traffic-chart").replaceChildren(...minutes.map((m) => {
    const bar = document.createElement("div");bar.className = "traffic-bar";bar.style.height = `${Math.max(1, m.requests / Math.max(1, peak) * 60)}px`;
    bar.dataset.limited = String(m.rate_limited > 0);bar.title = `${new Date(m.at*1000).toLocaleTimeString()} · ${m.at < data.capture_started-60 ? "unobserved" : m.requests+" requests"}`;return bar;
  }));
  const row = (name, value) => {
    const line = document.createElement("div"), label = document.createElement("span"), count = document.createElement("span");
    line.className = "traffic-row";label.textContent=name;count.textContent=value;line.append(label,count);return line;
  };
  $("#traffic-sources").replaceChildren(...data.sources.map((r) => row(`${r.source} · ${r.method}`, `${r.requests}${r.rate_limited ? " · "+r.rate_limited+" limited" : ""}`)));
  $("#traffic-topics").replaceChildren(...(data.topics.length ? data.topics.map((r) => row(r.name, `${r.requests}${r.rate_limited ? " · "+r.rate_limited+" limited" : ""}`)) : [row("No attributed conversations", "—")]));
  $("#traffic-coverage").textContent = `Capture since ${new Date(data.capture_started*1000).toLocaleString()}. Retained endpoint traffic only. Unknown origin: ${data.totals.unknown_source}; no topic: ${data.totals.unknown_topic}; incomplete metadata: ${data.totals.incomplete}. Message content is not recorded.`;
  if (data.alert_history_incomplete) $("#traffic-coverage").textContent += " Alert history exceeded its backlog bound; inspect retained traffic.";
}
async function refresh(force = false, readAlerts = true) {
  if (refreshing || !authenticated) return;
  if(!document.hidden)void heartbeatView?.refresh();
  if (conversationMode) {
    if(readAlerts)void refreshConversationAlerts();
    return conversationView?.refresh(force);
  }
  if (document.hidden && !force) return;
  refreshing = true;
  $("#refresh").disabled = true;
  if (!snapshot) $("#overview").textContent = "Reading native state…";
  else if (isStale()) offerStop();
  // This request remains independent of native Codex availability.
  const operations = sessionAlerts();
  const trafficRead = api("traffic").then(traffic).catch(() => traffic({state:"unavailable"}));
  try {
    snapshot = await api("state");
    render();
  } catch (e) {
    $("#feedback").textContent = e.message;
    offerStop();
    if (!snapshot) $("#overview").textContent = "State unavailable";
    if (snapshot && isStale())
      $("#freshness").textContent = "Stale observation";
    $("#resume").disabled = true;
  } finally {
    await Promise.all([operations, trafficRead]);
    refreshing = false;
    $("#refresh").disabled = false;
  }
}
let liveConversation;
function schedule() {
  clearInterval(timer);
  if (standaloneConversation && authenticated && conversationMode) {
    liveConversation ||= window.InteractionLive.mount({headers:authorizationHeaders, refresh:()=>refresh(true,false),
      streamChanged:()=>conversationView?.follow(),
      alertsChanged:refreshConversationAlerts,
      expired:()=>conversationView?.unauthenticated()});
    liveConversation.start();return;
  }
  liveConversation?.stop();
  if (!document.hidden || standaloneConversation) timer = setInterval(refresh, conversationMode ? 2000 : 10000);
}
$("#refresh").addEventListener("click", () => refresh(true));
for (const button of document.querySelectorAll("[data-filter]"))
  button.addEventListener("click", () => {
    filter = button.dataset.filter;
    for (const peer of document.querySelectorAll("[data-filter]"))
      peer.setAttribute("aria-pressed", String(peer === button));
    if (snapshot) sessions();
  });
$("#resume").addEventListener("click", () => {
  if (!snapshot || $("#resume").disabled) return;
  controlIntent = { operation: snapshot.stop.operation };
  $("#confirm").showModal();
});
$("#cancel").addEventListener("click", () => {
  controlIntent = undefined;
  $("#confirm").close();
});
$("#approve").addEventListener("click", async () => {
  $("#confirm").close();
  if (!controlIntent) return;
  const { operation } = controlIntent;
  controlIntent = undefined;
  $("#resume").disabled = true;
  pendingNonce = crypto.randomUUID();
  let failure;
  try {
    const op = await api("resume", { nonce: pendingNonce, operation });
    receipt(op);
    controlButton(op, false, snapshot?.sessions?.length || 0);
    $("#feedback").textContent = "Resume requested. Its observed progress will appear below.";
  } catch (e) {
    failure = `${e.message}. Check its status before trying another action.`;
    $("#feedback").textContent = failure;
  } finally {
    await refresh(true);
    if (failure) $("#feedback").textContent = failure;
  }
});
document.addEventListener("visibilitychange", () => {
  schedule();
  if (!document.hidden) refresh();
});
function theme() {
  const background = typeof getComputedStyle === "function"
    ? getComputedStyle(document.documentElement).getPropertyValue("--bg").trim() : "#090e17";
  for (const method of ["setHeaderColor", "setBackgroundColor", "setBottomBarColor"]) {
    try {
      tg?.[method]?.(background || "#090e17");
    } catch (_) {
      // Older clients may expose an SDK method without supporting its bridge.
    }
  }
}
theme();
window.addEventListener?.("home-style:resolved", theme);
tg?.onEvent?.("themeChanged", theme);
tg?.onEvent?.("activated", () => {
  schedule();
  refresh();
});
tg?.onEvent?.("deactivated", () => clearInterval(timer));
tg?.ready?.();
$("#conversation-alerts-toggle").addEventListener("click",()=>{
  if(!authenticated || !conversationMode || monitorOnly)return;
  const section=$("#operations");section.dataset.conversationOverlay="true";
  section.hidden=false;section.open=!section.open;
  $("#conversation-alerts-toggle").setAttribute("aria-expanded",String(section.open));
  if(section.open){$("#conversation-alerts-close").focus?.();void refreshConversationAlerts();}
});
$("#conversation-alerts-close").addEventListener("click",()=>{
  closeConversationAlerts();$("#conversation-alerts-toggle").focus?.();
});
document.addEventListener("keydown",event=>{
  if(event.key==="Escape" && $("#operations").dataset.conversationOverlay==="true" && $("#operations").open){
    closeConversationAlerts();$("#conversation-alerts-toggle").focus?.();event.preventDefault();event.stopPropagation();
  }
});
$("#operations").addEventListener("toggle",()=>{
  if(conversationMode && $("#operations").dataset.conversationOverlay==="true")
    $("#conversation-alerts-toggle").setAttribute("aria-expanded",String($("#operations").open));
});
const conversationView = window.Conversation?.mount({
  api,
  headers: () => ({"Content-Type":"application/json", "X-Dashboard-CSRF":csrf || "",...authorizationHeaders()}),
  setCsrf: (value) => { csrf = value; },
  modeChanged: (enabled, initial) => { conversationMode = enabled; clearConversationAlerts(); if (!initial) { schedule(); refresh(true); } },
  telegram: tg,
  readOnly: monitorOnly,
  standalone: standaloneConversation,
  onUnauthorized: error => { if(error.status===401)sharedSignInAction?.(); },
});
(async () => {
  if(standaloneConversation && document.documentElement.dataset.sharedAuth === 'true'){
    document.title='Daimon Interaction';
    const feedback=$('#feedback');
    const accessButton=el('button','Sign in');accessButton.type='button';
    let reconnecting, accessStatus;
    function accessUnavailable(status,message){
      accessStatus=status;
      accessButton.textContent=status===401?'Sign in':'Retry connection';
      feedback.replaceChildren(el('p',message||(status===401?'Sign in with your existing Daimon Matrix account.':
        status===403?'This account cannot access this conversation.':'Connection unavailable. Try reconnecting.')),accessButton);
    }
    const reconnect=()=>{
      if(reconnecting)return reconnecting;
      reconnecting=sharedAccess().then(access=>{
        sharedConversationConnected=true;authenticated=true;conversationView?.identity?.(access.actor_ref);
        const humanName=el('span',access.label);humanName.className='human-name';
        $('#conversation-account').replaceChildren(el('span','human: '),humanName);$('#conversation-account').hidden=false;
        feedback.replaceChildren();conversationView?.authenticated();schedule();
        // Re-read observations only; accepted or uncertain inputs are not replayed.
        void refresh(true);return true;
      }).catch(error=>{accessUnavailable(error.status);return false;}).finally(()=>{reconnecting=undefined;});
      return reconnecting;
    };
    sharedSignInAction=()=>{
      clearConversationAlerts();sharedConversationConnected=false;authenticated=false;
      $('#conversation-account').textContent='';$('#conversation-account').hidden=true;
      accessUnavailable(401,'Sign in again to reconnect.');
      void reconnect();
    };
    accessButton.addEventListener('click',async()=>{
      accessButton.disabled=true;
      try{
        if(await reconnect())return;
        if(accessStatus!==401)return;
        const result=await window.DaimonHomeAccess.createClient().signIn();
        if(result?.status!=='redirecting')location.reload();
      }catch(_){accessUnavailable(401,'Sign-in did not finish. You can try again.');}
      finally{accessButton.disabled=false;}
    });
    document.addEventListener('visibilitychange',()=>{if(!document.hidden&&!authenticated)void reconnect();});
    window.addEventListener('online',()=>{if(!authenticated)void reconnect();});
    for(const event of ['pageshow','focus'])window.addEventListener(event,()=>{if(!document.hidden&&!authenticated)void reconnect();});
    try{
      const access=await sharedAccess();
      csrf=access.csrf;sharedConversationConnected=true;authenticated=true;conversationView?.identity?.(access.actor_ref);
      const humanName=el('span',access.label);humanName.className='human-name';
      $('#conversation-account').replaceChildren(el('span','human: '),humanName);$('#conversation-account').hidden=false;
      feedback.replaceChildren();
      conversationView?.authenticated();await refresh(true);schedule();
    }catch(error){
      sharedConversationConnected=false;
      $('#conversation-account').textContent='';$('#conversation-account').hidden=true;
      accessUnavailable(error.status);
      if(error.status===401){
        try{await window.DaimonHomeAccess.createClient().signIn();}
        catch(_){/* Keep the explicit retry when a browser cancels sign-in. */}
      }else if(!error.status||error.status>=500){
        // A brief service failure can clear while the existing session is valid.
        // Retry the read once while visible and leave the manual retry available.
        setTimeout(()=>{if(!document.hidden&&!authenticated)void reconnect();},1500);
      }
    }
    return;
  }
  if(deviceMode){
    const storageKey=monitorOnly?'routing-monitor':'interaction-client';
    const title=monitorOnly?'Routing monitor':'Daimon Interaction';
    const feedback=$('#feedback'),label=el('label',monitorOnly?'Monitor access file ':'Conversation access file '),file=document.createElement('input');
    file.type='file';file.accept='.json,application/json';file.setAttribute('aria-label',monitorOnly?'Monitor credential':'Conversation access file');label.append(file);feedback.replaceChildren(label);
    document.title=title;
    let accessVersion=0;
    async function openCredential(value,version=++accessVersion){
      if(version!==accessVersion)return;
      const scope=monitorOnly?'monitor_readonly':'interaction_only';
      const fileScope=value?.scope || (value?.schema==='telecodex.companion-device/v1'?'interaction_only':undefined);
      if(fileScope!==scope || value.origin!==location.origin || value.prefix!==location.pathname.replace(/\/$/,'') || !/^Companion [A-Za-z0-9_-]{43}$/.test(value.authorization)
        || monitorOnly && !(value.expires>Date.now()/1000)
        || !monitorOnly && !/^[A-Za-z0-9_-]{43}$/.test(value.csrf))throw Error('Select a current '+(monitorOnly?'monitor':'conversation')+' access file for this receiver');
      deviceAuthorization=value.authorization;
      // The receiving grant is authoritative, including a renewed device whose
      // unchanged issuance file carries an earlier expiry. Never use cookies.
      const source=await api(window.GatewayClientV1.list());
      if(version!==accessVersion)return;
      const sourceLabel=source.viewer?.label || value.label || 'Selected receiver';
      csrf=source.csrf;
      document.title=title+' · '+sourceLabel;
      sessionStorage.setItem(storageKey,JSON.stringify(value));
      const access=el('details');access.append(el('summary',monitorOnly?'Change monitor access':'Change conversation access'),label);
      authenticated=true;conversationView?.authenticated();
      if(standaloneConversation){
        access.children[0].textContent='Connected · '+sourceLabel;
        feedback.replaceChildren(access);
      }else{
      feedback.replaceChildren(el('p','Source: '+sourceLabel),el('p',monitorOnly?'Read-only access until '+new Date((source.viewer?.expires || value.expires)*1000).toLocaleString()+'. Inputs, playback and session controls are disabled.':'Text and voice access to your conversation. Sessions administration is separate.'),access);
      }
      await refresh(true);schedule();
    }
    function clearCredential(){clearConversationAlerts();accessVersion++;deviceAuthorization=undefined;csrf=undefined;authenticated=false;conversationView?.unauthenticated?.();document.title=title;sessionStorage.removeItem(storageKey);}
    file.addEventListener('change',async()=>{
      clearConversationAlerts();const version=++accessVersion;authenticated=false;conversationView?.unauthenticated?.();
      try{const selected=file.files?.[0];if(!selected || selected.size>4096)throw Error('Select the small operator-issued access file');await openCredential(JSON.parse(await selected.text()),version);}
      catch(error){if(version===accessVersion){clearCredential();feedback.replaceChildren(label,el('p',error.message));}}
      finally{file.value='';}
    });
    try{const saved=sessionStorage.getItem(storageKey);if(saved)await openCredential(JSON.parse(saved));}
    catch(_){clearCredential();}
    return;
  }
  if (!tg?.initData) {
    $("#feedback").textContent =
      "Open Sessions from this bot’s Telegram menu to authenticate. Private data is not available in an ordinary browser.";
    $("#refresh").disabled = true;
    return;
  }
  try {
    const connection = await api("session", { init_data: tg.initData });
    // Older qualified backends still support the secure cookie transport.
    if (connection.session_token !== undefined) {
      if (!/^[A-Za-z0-9_-]{43}$/.test(connection.session_token))
        throw new Error("Invalid session response. Close and reopen Sessions");
      sessionToken = connection.session_token;
    }
    authenticated = true;
    $("#feedback").textContent = "";
    conversationView?.authenticated();
    // Some WebViews report hidden during launch and never emit visibilitychange.
    // Fetch the first observation once; periodic refresh still requires visibility.
    await refresh(true);
    schedule();
  } catch (e) {
    $("#feedback").textContent = e.message;
    $("#overview").textContent = "Connection unavailable";
    $("#refresh").disabled = true;
  }
})();

heartbeatView = window.InteractionHeartbeat?.mount({api, authenticated:()=>authenticated,canControl:()=>!monitorOnly});
