"use strict";
// Web adapter driver for tests/gateway_client_conformance_io.py. It loads the
// served dashboard/web/gateway-client.js route table and makes real loopback
// HTTP requests with the owner's dashboard session (bearer token and CSRF
// header), one JSON request per stdin line and one JSON answer per stdout line.
const net = require("net");
const path = require("path");
const readline = require("readline");

const client = require(path.resolve(__dirname, "../dashboard/web/gateway-client.js"));
const [base, origin] = process.argv.slice(2);
if (!base || !origin) throw new Error("usage: gateway_client_conformance_web.js BASE ORIGIN");

const session = {};

async function request(method, route, body, credentials = session) {
  const headers = { origin };
  if (credentials.authorization) headers.authorization = credentials.authorization;
  if (method === "POST" && credentials.csrf) headers["x-dashboard-csrf"] = credentials.csrf;
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(base + "/api/" + route, {
    method, headers, body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let value = null;
  try { value = JSON.parse(text); } catch { value = text; }
  return { status: response.status, body: value };
}

// Writes one complete original.submit request and closes the connection
// without reading any answer: an interrupted POST whose outcome the client
// never observed. The caller resolves it by reading original.receipt.
function interrupted(body) {
  const target = new URL(base + "/api/" + client.submit());
  const data = Buffer.from(JSON.stringify(body));
  const head = [
    `POST ${target.pathname} HTTP/1.1`, `Host: ${target.host}`, `Origin: ${origin}`,
    `Authorization: ${session.authorization}`, `X-Dashboard-CSRF: ${session.csrf}`,
    "Content-Type: application/json", `Content-Length: ${data.length}`, "Connection: close", "", "",
  ].join("\r\n");
  return new Promise((resolve, reject) => {
    const socket = net.connect(Number(target.port), target.hostname, () => {
      socket.write(Buffer.concat([Buffer.from(head), data]), () => {
        socket.destroy();
        resolve({ status: null, body: null, interrupted: true });
      });
    });
    socket.on("error", reject);
  });
}

const operations = {
  async login({ init_data }) {
    const login = await request("POST", "session", { init_data }, {});
    if (login.status !== 200) return login;
    session.authorization = "Bearer " + login.body.session_token;
    const page = await request("GET", client.list());
    session.csrf = page.body && page.body.csrf;
    return { status: page.status, body: { binding: page.body.binding } };
  },
  use({ authorization, csrf }) {
    session.authorization = authorization;
    session.csrf = csrf;
    return { status: 0, body: null };
  },
  routes: () => ({ status: 0, body: client.routes }),
  descriptor: () => request("GET", "gateway/v1"),
  list: ({ window }) => request("GET", client.list(window)),
  submit: ({ body }) => request(client.routes["original.submit"][0], client.submit(), body),
  receipt: ({ id }) => request(client.routes["original.receipt"][0], client.receipt(id)),
  trace: ({ id }) => request(client.routes["original.trace"][0], client.trace(id)),
  updates: ({ id }) => request(client.routes["original.updates"][0], client.updates(id)),
  interrupt: ({ body }) => interrupted(body),
  anonymous: ({ method, route }) => request(method, route, undefined, {}),
  raw: ({ method, route }) => request(method, route),
};

const lines = readline.createInterface({ input: process.stdin });
let queue = Promise.resolve();
lines.on("line", (line) => {
  queue = queue.then(async () => {
    const { op, args } = JSON.parse(line);
    let answer;
    try {
      answer = { ok: true, ...(await operations[op](args || {})) };
    } catch (error) {
      answer = { ok: false, error: String(error && error.stack || error) };
    }
    process.stdout.write(JSON.stringify(answer) + "\n");
  });
});
