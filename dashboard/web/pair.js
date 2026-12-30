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
      used: day => `Last used ${day}. It ends 30 days after its last use.`,
      removed: name => `“${name}” no longer has access.`, sign: "Sign in", signText: "Sign in to connect your phone.",
      other: "This account does not have access to this conversation.", failed: "There is no connection. Nothing changed.", again: "Try again",
    },
    es: {
      title: "Conectar DaimonApp", asks: name => `«${name}» quiere conectarse como vos. Va a leer y escribir tus conversaciones.`,
      same: "Seguí sólo si la app muestra este mismo código:", yes: "Conectar", no: "No es mío",
      accepted: "Listo, ya está conectado. Volvé a la app.", back: "Abrir DaimonApp", refused: "Rechazado. Ese dispositivo no tiene acceso.",
      gone: "Este pedido terminó. Empezá de nuevo desde la app.", start: "Para conectar un teléfono, abrí DaimonApp en él.",
      open: "Abrir DaimonApp acá", yours: "Tus dispositivos", remove: "Quitar", sure: "Quitar ahora",
      used: day => `Último uso: ${day}. Termina 30 días después del último uso.`,
      removed: name => `«${name}» ya no tiene acceso.`, sign: "Iniciar sesión", signText: "Iniciá sesión para conectar tu teléfono.",
      other: "Esta cuenta no tiene acceso a esta conversación.", failed: "No hay conexión. No cambió nada.", again: "Reintentar",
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
  async function decide(accept) {
    await call("api/gateway/v1/devices/waiting/" + challenge, { accept });
    if (accept) now.replaceChildren(make("p", say.accepted), row(app(say.back, "daimonapp://paired")));
    else now.replaceChildren(make("p", say.refused));
    await devices();
  }
  async function devices() {
    const all = (await call("api/gateway/v1/devices")).devices;
    list.hidden = all.length === 0;
    const items = make("ul");
    for (const one of all) {
      const day = new Date(one.used * 1000).toLocaleDateString(language, { day: "numeric", month: "long" });
      const about = make("div", one.label);
      about.append(make("div", say.used(day), { className: "soft" }));
      const item = make("li");
      // two presses: what is removed has to be connected again
      const remove = button(say.remove, async () => {
        if (remove.textContent !== say.sure) { remove.textContent = say.sure; return; }
        await call(`api/gateway/v1/devices/${one.id}/remove`, {});
        now.replaceChildren(make("p", say.removed(one.label)));
        await devices();
      });
      const id = "device-" + one.id.slice(0, 12);
      about.id = id;
      remove.setAttribute("aria-describedby", id);
      item.append(about, remove);
      items.append(item);
    }
    list.replaceChildren(make("h2", say.yours), items);
  }
  async function start() {
    try {
      token = (await call("api/interaction/access")).csrf;
      await devices();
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
