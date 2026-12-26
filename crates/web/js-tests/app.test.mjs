// What the dashboard's script decides by itself: the one-second rule for the double-send
// question and what it says about a send. Run with `node --test crates/web/js-tests/app.test.mjs`.
//
// The script runs against just enough of a page. The clock and the frames are the test's, so
// nothing waits.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const SOURCE = readFileSync(new URL("../src/assets/app.js", import.meta.url), "utf8");

/** One part of a selector: `tag`, `#id` and `[attribute]`, all optional. */
function fits(element, part) {
  const tag = part.match(/^[a-z]+/)?.[0];
  const id = part.match(/#([\w-]+)/)?.[1];
  const attributes = [...part.matchAll(/\[([\w-]+)\]/g)].map((found) => found[1]);
  return (
    (!tag || element.tag === tag) &&
    (!id || element.id === id) &&
    attributes.every((name) => element.hasAttribute(name))
  );
}

function matches(element, selector) {
  return selector.split(",").some((alternative) => {
    const parts = alternative.trim().split(/\s+/);
    if (!fits(element, parts.pop())) return false;
    let above = element.parent;
    for (const part of parts.reverse()) {
      while (above && !fits(above, part)) above = above.parent;
      if (!above) return false;
      above = above.parent;
    }
    return true;
  });
}

const attributeName = (key) => "data-" + key.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

class Element {
  constructor(tag, attributes = {}, ...children) {
    this.tag = tag;
    this.attributes = new Map(Object.entries(attributes));
    this.children = [];
    this.text = "";
    this.dataset = new Proxy(
      {},
      {
        get: (_, key) => this.attributes.get(attributeName(key)),
        set: (_, key, value) => (this.attributes.set(attributeName(key), String(value)), true),
      },
    );
    this.append(...children);
  }
  get id() {
    return this.attributes.get("id") ?? "";
  }
  set className(value) {
    this.attributes.set("class", value);
  }
  get className() {
    return this.attributes.get("class") ?? "";
  }
  set href(value) {
    this.attributes.set("href", value);
  }
  get textContent() {
    return this.text + this.children.map((child) => child.textContent ?? child).join("");
  }
  set textContent(value) {
    this.text = String(value);
    this.children = [];
  }
  hasAttribute(name) {
    return this.attributes.has(name);
  }
  getAttribute(name) {
    return this.attributes.get(name) ?? null;
  }
  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }
  removeAttribute(name) {
    this.attributes.delete(name);
  }
  get disabled() {
    return this.hasAttribute("disabled");
  }
  set disabled(value) {
    if (value) this.setAttribute("disabled", "");
    else this.removeAttribute("disabled");
  }
  append(...children) {
    for (const child of children) {
      if (typeof child !== "string") child.parent = this;
      this.children.push(child);
    }
  }
  replaceChildren(...children) {
    this.text = "";
    this.children = [];
    this.append(...children);
  }
  remove() {
    this.parent.children = this.parent.children.filter((child) => child !== this);
  }
  *descendants() {
    for (const child of this.children) {
      if (typeof child === "string") continue;
      yield child;
      yield* child.descendants();
    }
  }
  querySelectorAll(selector) {
    return [...this.descendants()].filter((element) => matches(element, selector));
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  matches(selector) {
    return matches(this, selector);
  }
  closest(selector) {
    for (let at = this; at; at = at.parent) if (matches(at, selector)) return at;
    return null;
  }
}

/** A chat page with the script running in it. */
function page(lang = "ko", overview = false) {
  const button = new Element("button", { type: "submit" });
  const result = new Element("div", { id: "send-result" });
  const prompt = new Element("textarea", { id: "prompt" });
  const composer = new Element("form", { id: "composer", action: "/s/key/send" }, prompt, result, button);
  composer.elements = { prompt };
  composer.requestSubmit = () => {};
  prompt.form = composer;
  const live = new Element("div", { id: "live", "data-poll": "", "data-read": "" });
  if (overview) live.setAttribute("data-overview", "");
  const connection = new Element("div", { id: "connection" });
  const body = new Element("body", {}, connection, live, composer);

  const listeners = new Map();
  const frames = [];
  const triggered = [];
  const clock = { now: 0 };
  const intervals = [];
  const document = {
    hidden: false,
    documentElement: { lang, style: { setProperty() {} }, scrollHeight: 0 },
    addEventListener(type, listener) {
      listeners.set(type, [...(listeners.get(type) ?? []), listener]);
    },
    getElementById: (id) => body.querySelector("#" + id),
    querySelector: (selector) => body.querySelector(selector),
    querySelectorAll: (selector) => body.querySelectorAll(selector),
    createElement: (tag) => (tag === "template" ? { innerHTML: "" } : new Element(tag)),
  };
  vm.runInNewContext(SOURCE, {
    document,
    Date: class extends Date {
      static now() { return clock.now; }
    },
    setInterval: (callback) => intervals.push(callback),
    performance: { now: () => clock.now },
    requestAnimationFrame: (run) => frames.push(run),
    htmx: { trigger: (target, name) => triggered.push([target, name]) },
    ResizeObserver: class {
      observe() {}
    },
    Intl,
    innerHeight: 800,
    scrollY: 0,
    scrollTo() {},
    scrollBy() {},
  });

  let requests = 0;
  const emit = (type, event) => {
    for (const listener of listeners.get(type) ?? []) listener(event);
    return event;
  };
  /** Paints: every frame asked for, and the ones those ask for. */
  const paint = () => {
    while (frames.length) frames.shift()();
  };
  /** The server's answer with the question, painted when the clock reads `at`. */
  const question = (at) => {
    result.replaceChildren(new Element("span", { "data-question": "" }));
    emit("htmx:afterSwap", { detail: { target: result } });
    if (at === undefined) return;
    clock.now = at;
    paint();
  };
  /** A click made at `at` and handled now. Says whether a request went out. */
  const press = (at) => {
    const xhr = { status: 0, getResponseHeader: () => null };
    emit("pointerdown", { target: button, timeStamp: at });
    emit("click", { target: button, timeStamp: at });
    const event = emit("htmx:beforeRequest", {
      detail: { elt: composer, xhr, requestConfig: { elt: composer } },
      preventDefault() {
        this.prevented = true;
      },
    });
    return event.prevented ? null : xhr;
  };
  const answer = (elt, xhr, status, headers = {}) => {
    xhr.status = status;
    xhr.getResponseHeader = (name) => headers[name] ?? null;
    emit("htmx:afterRequest", { detail: { elt, xhr } });
  };
  /** A request of a polled region, to be answered later. */
  const poll = (elt = live) => {
    const xhr = {};
    emit("htmx:beforeRequest", {
      detail: { elt, xhr, requestConfig: { elt } },
      preventDefault() {},
    });
    requests += 1;
    return xhr;
  };
  const said = () => result.textContent.replaceAll("\u00a0", " ");
  return {
    button, result, composer, live, body, document, clock, triggered,
    emit, paint, question, press, answer, poll, said, intervals,
  };
}

test("elapsed labels age locally without replacing an unchanged fragment", () => {
  for (const lang of ["ko", "en"]) {
    const ui = page(lang, true);
    const time = new Element("time", { "data-elapsed": "1000" });
    const markup = '<time data-elapsed="1000"></time>';
    const swap = () => {
      const detail = {
        requestConfig: { elt: ui.live }, target: ui.live, shouldSwap: true, serverResponse: markup,
      };
      ui.emit("htmx:beforeSwap", { detail });
      return detail.shouldSwap;
    };
    assert.equal(swap(), true);
    ui.live.append(time);
    ui.emit("htmx:afterSwap", { detail: { target: ui.live } });
    assert.equal(time.textContent, lang === "ko" ? "방금" : "Just now");
    for (const [minutes, ko, en] of [
      [1, "1분 전", "1 min ago"], [120, "2시간 전", "2 hr ago"],
      [1440, "1일 전", "1 day ago"], [2880, "2일 전", "2 days ago"],
    ]) {
      ui.clock.now = 1000 + minutes * 60_000;
      for (const tick of ui.intervals) tick();
      assert.equal(time.textContent, lang === "ko" ? ko : en);
      assert.equal(swap(), false);
    }
    assert.deepEqual(ui.triggered, []);
  }
});

test("a press within a second of the question is refused and says so, every time", () => {
  const ui = page();
  ui.question(10_000);
  assert.equal(ui.press(10_999), null);
  const first = ui.result.querySelector("[data-hasty]");
  assert.match(ui.said(), /너무 빨랐어/);
  assert.equal(ui.press(11_500), null);
  const second = ui.result.querySelector("[data-hasty]");
  assert.notEqual(second, first, "drawn anew, so it is seen and read out again");
  assert.equal(ui.result.querySelectorAll("[data-hasty]").length, 1);
  assert.ok(ui.result.querySelector("[data-question]"), "the question stays");
  assert.ok(ui.press(12_500), "a second after the last press");
});

test("a second to the millisecond is enough", () => {
  const ui = page();
  ui.question(10_000);
  assert.ok(ui.press(11_000));
});

test("a press counts from when it was made, not from when the page handled it", () => {
  const ui = page();
  ui.question(10_000);
  ui.clock.now = 30_000;
  assert.equal(ui.press(10_200), null);
});

test("nothing answers a question that has not been painted", () => {
  const ui = page();
  ui.question();
  ui.clock.now = 30_000;
  assert.equal(ui.press(29_000), null);
  ui.paint();
  assert.equal(ui.press(29_500), null, "made while it was not on screen");
  assert.ok(ui.press(31_000));
});

test("Enter and the send shortcut are timed like a click", () => {
  const ui = page();
  ui.question(10_000);
  const key = (target, timeStamp, more) =>
    ui.emit("keydown", { key: "Enter", target, timeStamp, preventDefault() {}, ...more });
  const handled = () => {
    ui.clock.now = 30_000;
    return ui.emit("htmx:beforeRequest", {
      detail: { elt: ui.composer, xhr: {}, requestConfig: { elt: ui.composer } },
      preventDefault() {
        this.prevented = true;
      },
    }).prevented;
  };
  key(ui.button, 10_100);
  assert.ok(handled());
  key(ui.composer.elements.prompt, 10_300, { metaKey: true });
  assert.ok(handled());
});

test("a held key does not answer the question it raised", () => {
  const ui = page();
  let submitted = 0;
  ui.composer.requestSubmit = () => (submitted += 1);
  const held = (key, target, timeStamp, more) =>
    ui.emit("keydown", {
      key, target, timeStamp, repeat: true, ...more,
      preventDefault() {
        this.prevented = true;
      },
    });
  ui.question(10_000);
  assert.ok(held("Enter", ui.button, 12_000).prevented, "the browser would click again");
  held("Enter", ui.composer.elements.prompt, 12_000, { metaKey: true });
  assert.equal(submitted, 0);
  // Space clicks when it is let go, and counts from when it went down.
  held(" ", ui.button, 9_900, { repeat: false });
  held(" ", ui.button, 12_000);
  ui.emit("click", { target: ui.button, timeStamp: 12_100 });
  ui.clock.now = 12_100;
  const sent = ui.emit("htmx:beforeRequest", {
    detail: { elt: ui.composer, xhr: {}, requestConfig: { elt: ui.composer } },
    preventDefault() {
      this.prevented = true;
    },
  });
  assert.ok(sent.prevented);
});

test("English distinguishes an unknown send from a refusal", () => {
  const ui = page("en");
  const request = ui.press(1);
  assert.equal(ui.said(), "Sending…");
  ui.answer(ui.composer, request, 504);
  assert.equal(ui.said(), "Could not confirm whether the task was sent. Check the task list first.");
  assert.equal(ui.result.querySelector("a[href]").getAttribute("href"), "/s/key/tasks");
  ui.answer(ui.composer, ui.press(2), 413);
  assert.equal(ui.said(), "Not sent.");
});

test("English keeps the one-second rule and warns about restarting a silent daemon", () => {
  const ui = page("en");
  ui.question(100);
  assert.equal(ui.press(1099), null);
  assert.match(ui.said(), /Too soon/);
  assert.ok(ui.press(2099));
  ui.answer(ui.live, ui.poll(), 504);
  const banner = ui.document.getElementById("connection");
  assert.match(banner.textContent, /may interrupt tasks/);
  ui.answer(ui.live, ui.poll(), 503);
  assert.match(banner.textContent, /daemon is off/);
  assert.equal(banner.querySelector("code").textContent, "nunchi daemon");
});

test("a send that timed out is unknown and links to the task list", () => {
  const ui = page();
  ui.answer(ui.composer, ui.press(1), 504);
  assert.match(ui.said(), /보냈는지 확인하지 못했어\. 작업 목록을 먼저 확인해\./);
  assert.equal(ui.result.querySelector("a[href]").getAttribute("href"), "/s/key/tasks");
});

test("a send the server turned down was not sent", () => {
  const ui = page();
  ui.answer(ui.composer, ui.press(1), 413);
  assert.equal(ui.said(), "못 보냈어.");
});

test("a dropped connection says pressing again is safe", () => {
  const ui = page();
  ui.press(1);
  ui.emit("htmx:sendError", { detail: { elt: ui.composer } });
  assert.match(ui.said(), /두 번 보내지 않아/);
});

test("'the daemon is off' reads as the earlier send once it answers again", () => {
  const ui = page();
  const stale = ui.poll();
  const xhr = ui.press(1);
  ui.result.replaceChildren(new Element("span", { "data-was-off": "" }, "데몬이 꺼져 있어서 못 보냈어."));
  ui.answer(ui.composer, xhr, 200);
  ui.answer(ui.live, stale, 200);
  assert.doesNotMatch(ui.said(), /아까/, "a poll from before the send says nothing new");
  ui.answer(ui.live, ui.poll(), 200);
  assert.match(ui.said(), /아까 누른 글은 데몬이 꺼져 있어서 못 보냈어/);
});

test("an answer overtaken by 'the daemon is off' does not say it is back", () => {
  const ui = page();
  const menu = new Element("nav", { "data-poll": "" });
  const xhr = ui.press(1);
  ui.result.replaceChildren(new Element("span", { "data-was-off": "" }, "데몬이 꺼져 있어서 못 보냈어."));
  ui.answer(ui.composer, xhr, 200);
  const late = ui.poll();
  ui.answer(menu, ui.poll(menu), 503);
  ui.answer(ui.live, late, 200);
  assert.doesNotMatch(ui.said(), /아까/);
  ui.answer(ui.live, ui.poll(), 200);
  assert.match(ui.said(), /아까/);
});

test("the answer is acknowledged once the hidden tab is looked at", () => {
  const ui = page();
  const ack = new Element("span", { "data-ack": "f" });
  ui.result.append(ack);
  const request = () =>
    ui.emit("htmx:beforeRequest", {
      detail: { elt: ack, xhr: {}, requestConfig: { elt: ack } },
      preventDefault() {
        this.prevented = true;
      },
    }).prevented ?? false;
  ui.document.hidden = true;
  assert.equal(request(), true);
  ui.document.hidden = false;
  ui.emit("visibilitychange", {});
  assert.ok(ui.triggered.some(([target, name]) => target === ack && name === "refresh"));
  assert.equal(request(), false);
});

test("with no agent to pick, the button is shut and says why", () => {
  const ui = page();
  const picker = new Element("select", { id: "agent" });
  ui.composer.append(picker);
  picker.form = ui.composer;
  ui.composer.querySelector = (selector) => ui.body.querySelector(selector);
  ui.question(1);
  picker.options = [{ value: "" }];
  ui.emit("htmx:afterSwap", { detail: { target: picker } });
  assert.ok(ui.button.disabled);
  assert.match(ui.said(), /맡길 비서가 없어/);
  picker.options = [{ value: "echo" }];
  ui.emit("htmx:afterSwap", { detail: { target: picker } });
  assert.ok(!ui.button.disabled);
  assert.equal(ui.said(), "");
  assert.ok(ui.result.querySelector("[data-question]"), "the next press answers it");
});
