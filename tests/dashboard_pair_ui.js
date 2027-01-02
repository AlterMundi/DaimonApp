"use strict";
// The page where the person connects an app, over a small document and a Home that fails as it is told.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../dashboard/web/pair.js"), "utf8");
const challenge = "a".repeat(64);

class Node {
  constructor(kind) { this.kind = kind; this.children = []; this.words = ""; this.heard = {}; this.hidden = false; }
  set textContent(text) { this.words = text; this.children = []; }
  get textContent() { return this.words + this.children.map(one => typeof one === "string" ? one : one.textContent).join(" "); }
  append(...more) { this.children.push(...more); }
  replaceChildren(...more) { this.words = ""; this.children = more; }
  addEventListener(name, act) { this.heard[name] = act; }
  setAttribute() {}
  every(kind) { return this.children.flatMap(one => typeof one === "string" ? [] : [...(one.kind === kind ? [one] : []), ...one.every(kind)]); }
}

/** A page over a Home: `devices` it has, who `waits`, and how the next calls to a path `fail`. */
async function open(home, search = "?device=" + challenge) {
  const parts = { "#title": new Node("h1"), "#now": new Node("section"), "#devices": new Node("section") };
  const said = (status, value) => ({ ok: status < 300, status, json: async () => value });
  const context = {
    navigator: { language: "en" }, location: { search, origin: "https://home.test", pathname: "/interaction/pair" },
    document: { documentElement: {}, createElement: kind => new Node(kind), querySelector: name => parts[name] },
    URLSearchParams, AbortSignal, Date, Error, Object, JSON, encodeURIComponent, window: {},
    fetch: async (url, { method, body }) => {
      home.calls.push(method + " " + url);
      const failure = home.fail(method, url);
      if (failure === "before") throw Error("no connection");
      let answer = said(404, {});
      if (url.endsWith("/access")) answer = said(200, { csrf: "token" });
      else if (url.endsWith("/devices")) answer = said(200, { devices: home.devices });
      else if (url.endsWith("/remove")) { home.devices = []; answer = said(200, {}); }
      else if (home.waits && method === "GET") answer = said(200, { label: "Phone", device: "phone", code: "123456" });
      else if (home.waits) {
        home.waits = false;
        if (JSON.parse(body).accept) home.devices = [{ id: challenge, label: "Phone", device: "phone", used: 1, expires: 2 }];
        answer = said(200, {});
      }
      if (failure === "after") throw Error("the answer was lost");
      return answer;
    },
  };
  vm.runInNewContext(source, context);
  const settle = async () => { for (let i = 0; i < 40; i += 1) await null; await new Promise(setImmediate); };
  await settle();
  const press = async (where, text) => {
    const button = parts[where].every("button").find(one => one.words === text);
    assert.ok(button, `${text} in ${parts[where].textContent}`);
    await button.heard.click();
    await settle();
  };
  return { now: () => parts["#now"].textContent, list: () => parts["#devices"].textContent, press };
}

const home = more => ({ devices: [], waits: true, calls: [], fail: () => null, ...more });

(async () => {
  let one = home(), page = await open(one);
  assert.match(page.now(), /“Phone” wants to connect.*123 456/s);
  await page.press("#now", "Connect");
  assert.match(page.now(), /Connected/);
  assert.match(page.list(), /Phone/);

  // It is done and only the list fails: what was done stays said.
  one = home(); page = await open(one);
  one.fail = (method, url) => method === "GET" && url.endsWith("/devices") ? "before" : null;
  await page.press("#now", "Connect");
  assert.match(page.now(), /Connected/);
  assert.match(page.list(), /could not be read/);
  one.fail = () => null;
  await page.press("#devices", "Try again");
  assert.match(page.list(), /Phone/);

  // One that who takes care of the home let in says who and when; the others do not. What was said is no name.
  const approved = { operator: "human:telegram:1", user: 1000, said: "Nicolás, by CompAII", at: 86400 * 40 + 60 * 90 };
  const shown = async more => {
    const device = { id: "c".repeat(64), label: "New", used: 1, expires: 2, approved: { ...approved, ...more } };
    one = home({ waits: false, devices: [device, { id: "b".repeat(64), label: "Old", used: 1, expires: 2, approved: null }] });
    page = await open(one, "");
    assert.equal(page.list().split("takes care").length, 2);
    return page.list();
  };
  const moment = new Date(approved.at * 1000).toLocaleString("en", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" });
  const first = await shown({}), second = await shown({ operator: "human:telegram:2" }), unsaid = await shown({ said: null });
  for (const list of [first, unsaid]) assert.ok(list.includes(`by human:telegram:1, who takes care of this home, on ${moment}.`), list);
  assert.ok(second.includes("by human:telegram:2,") && !second.includes("telegram:1"), second);
  assert.ok(first.includes("Said then: “Nicolás, by CompAII”") && !unsaid.includes("Said then"), first);

  // The same when one is removed.
  one = home({ waits: false, devices: [{ id: "b".repeat(64), label: "Old", used: 1, expires: 2 }] });
  page = await open(one, "");
  one.fail = (method, url) => method === "GET" && url.endsWith("/devices") ? "before" : null;
  await page.press("#devices", "Remove");
  await page.press("#devices", "Remove now");
  assert.match(page.now(), /“Old” no longer has access/);

  // The answer to the decision is lost: it is unconfirmed, and it is looked at, not decided again.
  for (const [lost, then] of [["after", /Connected/], ["before", /wants to connect/]]) {
    one = home(); page = await open(one);
    one.fail = method => method === "POST" ? lost : null;
    await page.press("#now", "Connect");
    assert.match(page.now(), /may be done or not/);
    assert.doesNotMatch(page.now(), /Nothing changed|Connected/);
    await page.press("#now", "See how it is");
    assert.match(page.now(), then);
    assert.equal(one.calls.filter(call => call.startsWith("POST")).length, 1);
  }
})().catch(error => { console.error(error); process.exit(1); });
