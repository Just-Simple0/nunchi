import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const SOURCE = readFileSync(new URL("../src/assets/login.js", import.meta.url), "utf8");
const BASE = "/s/" + "0123456789abcdef".repeat(4);

async function visit({ login = 401, stored = null, session = 200 }) {
  const storage = new Map([["nunchi-base", stored]]);
  const messages = ["start", "spent", "unreachable"].map((login) => ({
    dataset: { login },
    hidden: login !== "start",
  }));
  const requests = [];
  const location = {
    hash: "#test-marker",
    pathname: "/",
    replace(path) { this.destination = path; },
  };
  vm.runInNewContext(SOURCE, {
    location,
    history: {
      replaceState(_state, _title, path) {
        location.hash = new URL(path, "http://127.0.0.1/").hash;
      },
    },
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, value),
    },
    document: { querySelectorAll: (selector) => selector === "[data-login]" ? messages : [] },
    addEventListener() {},
    async fetch(path, { method = "GET", body } = {}) {
      requests.push({ path, method, body, hash: location.hash });
      const status = path === "/login" ? login : session;
      return { status, ok: status === 200, text: async () => BASE };
    },
  });
  // All responses are already resolved; let their promise callbacks finish.
  await new Promise(setImmediate);
  return {
    requests,
    destination: location.destination,
    stored: storage.get("nunchi-base"),
    visible: messages.filter((m) => !m.hidden).map((m) => m.dataset.login),
  };
}

test("a good code stores the issued path and opens chat", async () => {
  const page = await visit({ login: 200 });
  assert.equal(page.stored, BASE);
  assert.equal(page.destination, BASE + "/chat");
  assert.deepEqual(page.requests.map((r) => r.path), ["/login"]);
});

test("a refused code resumes a live session without forwarding the code", async () => {
  const page = await visit({ stored: BASE });
  assert.deepEqual(page.requests.map((r) => r.path), ["/login", BASE + "/part/agents"]);
  assert.equal(page.requests[1].method, "GET");
  assert.equal(page.requests[1].body, undefined);
  assert.equal(page.destination, BASE + "/chat");
});

test("a refused code and a refused session show the spent message", async () => {
  const page = await visit({ stored: BASE, session: 401 });
  assert.deepEqual(page.requests.map((r) => r.path), ["/login", BASE + "/part/agents"]);
  assert.equal(page.destination, undefined);
  assert.deepEqual(page.visible, ["spent"]);
});

test("a refused code never causes a request to a malformed stored path", async () => {
  for (const stored of [
    "//example.invalid" + BASE,
    "/x/" + BASE.slice(3),
    "/s/" + "A".repeat(64),
    "/s/" + "g".repeat(64),
    BASE.slice(0, -1),
    BASE + "0",
    BASE + "?next",
    BASE + "#fragment",
    BASE + "\n",
  ]) {
    const page = await visit({ stored });
    assert.deepEqual(page.requests.map((r) => r.path), ["/login"]);
    assert.equal(page.destination, undefined);
    assert.deepEqual(page.visible, ["spent"]);
  }
});

test("the fragment is gone before the first request and stays gone", async () => {
  const { requests } = await visit({ stored: BASE });
  assert.deepEqual(requests.map((r) => r.hash), ["", ""]);
  assert.equal(requests[0].method, "POST");
  assert.equal(requests[0].body, "test-marker");
});
