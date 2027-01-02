"use strict";
// The person accepts an app as a device of theirs, and sees and removes the ones they have.
(() => {
  const words = {
    en: {
      title: "Connect DaimonApp", asks: name => `“${name}” wants to connect as you. It will read and write your conversations.`,
      same: "Go on only if the app shows this same code:", yes: "Connect", no: "Not mine",
      accepted: "Connected. Go back to the app.", back: "Open DaimonApp", refused: "Refused. That device has no access.",
      gone: "This request ended. Start again from the app.", start: "To connect a phone, open DaimonApp on it.",
      open: "Open DaimonApp here", yours: "Your devices", remove: "Remove", sure: "Remove now",
      used: day => `Last used ${day}. It has access until you remove it.`,
      approved: (who, when) => `Let in for you by ${who}, who takes care of this home, on ${when}.`, said: words => `Said then: “${words}”`,
      removed: name => `“${name}” no longer has access.`, sign: "Sign in", signText: "Sign in to connect your phone.",
      other: "This account does not have access to this conversation.", failed: "There is no connection.", again: "Try again",
      unsure: "No answer came, so it may be done or not.", look: "See how it is", unlisted: "Your devices could not be read.",
    },
    es: {
      title: "Conectar DaimonApp", asks: name => `«${name}» quiere conectarse como vos. Va a leer y escribir tus conversaciones.`,
      same: "Seguí sólo si la app muestra este mismo código:", yes: "Conectar", no: "No es mío",
      accepted: "Listo, ya está conectado. Volvé a la app.", back: "Abrir DaimonApp", refused: "Rechazado. Ese dispositivo no tiene acceso.",
      gone: "Este pedido terminó. Empezá de nuevo desde la app.", start: "Para conectar un teléfono, abrí DaimonApp en él.",
      open: "Abrir DaimonApp acá", yours: "Tus dispositivos", remove: "Quitar", sure: "Quitar ahora",
      used: day => `Último uso: ${day}. Tiene acceso hasta que lo quites.`,
      approved: (who, when) => `Lo dejó entrar por vos ${who}, que cuida esta casa, el ${when}.`, said: words => `Se dijo entonces: «${words}»`,
      removed: name => `«${name}» ya no tiene acceso.`, sign: "Iniciar sesión", signText: "Iniciá sesión para conectar tu teléfono.",
      other: "Esta cuenta no tiene acceso a esta conversación.", failed: "No hay conexión.", again: "Reintentar",
      unsure: "No llegó la respuesta: puede estar hecho o no.", look: "Ver cómo quedó", unlisted: "No se pudieron leer tus dispositivos.",
    },
  };
  const language = navigator.language?.startsWith("es") ? "es" : "en";
  const say = words[language];
  document.documentElement.lang = language;
  document.title = say.title;
  document.querySelector("#title").textContent = say.title;
  const now = document.querySelector("#now"), list = document.querySelector("#devices");
  const asked = new URLSearchParams(location.search).get("device");
  const challenge = /^[a-f0-9]{64}$/.test(asked ?? "") ? asked : null;
  let token = "";

  function make(kind, text, more = {}) {
    const node = document.createElement(kind);
    if (text !== undefined) node.textContent = text;
    return Object.assign(node, more);
  }
  function button(text, press, main) {
    const node = make("button", text, { type: "button", className: main ? "main" : "" });
    node.addEventListener("click", async () => {
      node.disabled = true;
      try { await press(node); } catch (error) { wrong(error); } finally { node.disabled = false; }
    });
    return node;
  }
  function row(...nodes) {
    const node = make("div", undefined, { className: "row" });
    node.append(...nodes);
    return node;
  }
  async function call(path, body) {
    let answer;
    try {
      answer = await fetch(path, {
        method: body === undefined ? "GET" : "POST", credentials: "same-origin", cache: "no-store", redirect: "error",
        headers: body === undefined ? {} : { "Content-Type": "application/json", "X-Dashboard-CSRF": token },
        body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(20000),
      });
    } catch (_) { throw Object.assign(Error("no connection"), { status: 0 }); }
    if (!answer.ok) throw Object.assign(Error("refused"), { status: answer.status });
    return answer.json();
  }
  function wrong(error) {
    if (error.status === 401) {
      now.replaceChildren(make("p", say.signText), row(button(say.sign, async () => {
        const result = await window.DaimonHomeAccess.createClient().signIn();
        if (result?.status !== "redirecting") location.reload();
      }, true)));
    } else if (error.status === 403) {
      now.replaceChildren(make("p", say.other, { className: "wrong" }));
    } else if (error.status === 404) {
      now.replaceChildren(make("p", say.gone));
    } else {
      now.replaceChildren(make("p", say.failed, { className: "wrong" }), row(button(say.again, start, true)));
    }
  }
  function app(text, address) {
    return make("a", text, { href: address, className: "button main" });
  }
  // Something was asked for: without its answer nobody knows here whether it was done. It is not asked
  // again, it is looked at.
  async function change(path, body) {
    try { await call(path, body); } catch (error) {
      if (error.status && error.status < 500) throw error;
      now.replaceChildren(make("p", say.unsure, { className: "wrong" }), row(button(say.look, start, true)));
      return false;
    }
    return true;
  }
  function accepted() {
    now.replaceChildren(make("p", say.accepted), row(app(say.back, "daimonapp://paired")));
  }
  async function decide(accept) {
    if (!await change("api/gateway/v1/devices/waiting/" + challenge, { accept })) return;
    if (accept) accepted();
    else now.replaceChildren(make("p", say.refused));
    await relist();
  }
  // what was done stays said when only the list cannot be read
  async function relist() {
    try { await devices(); } catch (_) {
      list.hidden = false;
      list.replaceChildren(make("p", say.unlisted, { className: "soft" }), row(button(say.again, relist)));
    }
  }
  async function devices() {
    const all = (await call("api/gateway/v1/devices")).devices;
    list.hidden = all.length === 0;
    const items = make("ul");
    const date = { day: "numeric", month: "long" };
    const of = at => new Date(at * 1000).toLocaleDateString(language, date);
    const moment = at => new Date(at * 1000).toLocaleString(language, { ...date, hour: "2-digit", minute: "2-digit" });
    for (const one of all) {
      const day = of(one.used);
      const about = make("div", one.label);
      about.append(make("div", say.used(day), { className: "soft" }));
      // who let it in, when it was not this person; what was said of it is apart, and says nobody's name for sure
      const how = one.approved;
      if (how) about.append(make("div", say.approved(how.operator, moment(how.at)), { className: "soft" }));
      if (how?.said) about.append(make("div", say.said(how.said), { className: "soft" }));
      const item = make("li");
      // two presses: what is removed has to be connected again
      const remove = button(say.remove, async () => {
        if (remove.textContent !== say.sure) { remove.textContent = say.sure; return; }
        if (!await change(`api/gateway/v1/devices/${one.id}/remove`, {})) return;
        now.replaceChildren(make("p", say.removed(one.label)));
        await relist();
      });
      const id = "device-" + one.id.slice(0, 12);
      about.id = id;
      remove.setAttribute("aria-describedby", id);
      item.append(about, remove);
      items.append(item);
    }
    list.replaceChildren(make("h2", say.yours), items);
    return all;
  }
  async function start() {
    try {
      token = (await call("api/interaction/access")).csrf;
      const all = await devices();
      if (all.some(one => one.id === challenge)) { accepted(); return; }
      if (!challenge) {
        const home = encodeURIComponent(location.origin + location.pathname.replace(/pair$/, ""));
        now.replaceChildren(make("p", say.start), row(app(say.open, "daimonapp://connect?home=" + home)));
        return;
      }
      const ask = await call("api/gateway/v1/devices/waiting/" + challenge);
      now.replaceChildren(make("p", say.asks(ask.label)), make("p", say.same, { className: "soft" }),
        make("p", ask.code.slice(0, 3) + " " + ask.code.slice(3), { className: "code" }),
        row(button(say.yes, () => decide(true), true), button(say.no, () => decide(false))));
    } catch (error) { wrong(error); }
  }
  void start();
})();
