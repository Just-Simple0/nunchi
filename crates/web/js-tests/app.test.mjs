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
  const className = part.match(/\.([\w-]+)/)?.[1];
  const attributes = [...part.matchAll(/\[([\w-]+)\]/g)].map((found) => found[1]);
  return (
    (!tag || element.tag === tag) &&
    (!id || element.id === id) &&
    (!className || element.className.split(/\s+/).includes(className)) &&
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

// The fixtures use plain text inside time elements. Keep the rest of the markup
// verbatim so the swap tests can also observe a change outside those elements.
class Template {
  set innerHTML(markup) {
    this.content = new Element("fragment");
    this.parts = [];
    const source = markup ?? "";
    let offset = 0;
    for (const match of source.matchAll(/(<time ([^>]+)>)([^<]*)<\/time>/g)) {
      const attrs = [...match[2].matchAll(/([\w-]+)="([^"]*)"/g)].map(([, k, v]) => [k, v]);
      const node = new Element("time", Object.fromEntries(attrs), match[3]);
      this.content.append(node);
      this.parts.push(source.slice(offset, match.index), match[1], node, "</time>");
      offset = match.index + match[0].length;
    }
    this.parts.push(source.slice(offset));
  }
  get innerHTML() {
    return this.parts.map((part) => part.textContent ?? part).join("");
  }
}

const box = (value) => Object.assign(new Element("input"), { value, checked: false });

/** A chat page with the script running in it. A room has a box for each agent in `room`. */
function page(lang = "ko", overview = false, { loaded = true, room, passing = false, arrived = false, hidden = false, section = "chat", initial = "" } = {}) {
  const button = new Element("button", { type: "submit" });
  const result = new Element("div", { id: "send-result" });
  const prompt = new Element("textarea", { id: "prompt" });
  const note = new Element("div", { id: "agent-note" });
  const formId = new Element("input", { id: "form-id" });
  const composer = new Element(
    "form", { id: "composer", action: "/s/key/send" }, formId, prompt, note, result, button,
  );
  if (room) {
    // The script reads each region as it starts, so the boxes and their markup are there first.
    const group = new Element("div", { id: "agents", "data-poll": "" }, ...room.map(box));
    group.innerHTML = room.join();
    composer.append(group);
  }
  composer.elements = { prompt };
  composer.requestSubmit = () => {};
  prompt.form = composer;
  const live = new Element("div", { id: "live", "data-poll": "", "data-read": "" });
  live.innerHTML = initial;
  if (overview) live.setAttribute("data-overview", "");
  const connection = new Element("div", { id: "connection" });
  const body = new Element("body", {}, connection, live, composer);
  body.dataset.section = section;
  if (passing) {
    // The page that passes a reply on arrives with its question.
    body.append(
      new Element("div", { id: "pass-result" }, new Element("span", { "data-question": "" })),
      new Element("form", { id: "pass-send" }, new Element("button", { type: "submit" })),
    );
  }

  if (arrived) body.append(new Element("span", { "data-ack": "f" }));

  const listeners = new Map();
  const frames = [];
  const triggered = [];
  const clock = { now: 0 };
  const intervals = [];
  const listen = (type, listener) =>
    listeners.set(type, [...(listeners.get(type) ?? []), listener]);
  const document = {
    body,
    hidden,
    documentElement: { lang, style: { setProperty() {} }, scrollHeight: 0 },
    addEventListener: listen,
    getElementById: (id) => body.querySelector("#" + id),
    querySelector: (selector) => body.querySelector(selector),
    querySelectorAll: (selector) => body.querySelectorAll(selector),
    createElement: (tag) => (tag === "template" ? new Template() : new Element(tag)),
  };
  vm.runInNewContext(SOURCE, {
    document,
    addEventListener: listen,
    Date: class extends Date {
      constructor(...args) { super(...(args.length ? args : [clock.now])); }
      static now() { return clock.now; }
    },
    setInterval: (callback) => intervals.push(callback),
    performance: { now: () => clock.now },
    requestAnimationFrame: (run) => frames.push(run),
    ...(loaded && { htmx: {
      trigger: (target, name) => triggered.push([target, name]),
      process: (target) => triggered.push([target, "processed"]),
    } }),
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
  /** The answer that says a task went, with the agents to untick where only some got it. */
  const went = (...marks) => {
    const ack = new Element("span", { "data-ack": "f" });
    result.replaceChildren(...marks.map((agent) => new Element("span", { "data-done": agent })), ack);
    // htmx announces it again for the form id that comes with it.
    for (let n = 0; n < 2; n += 1) emit("htmx:afterSwap", { detail: { target: result } });
    return ack;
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
    emit, paint, question, went, press, answer, poll, said, intervals,
  };
}

test("focus reveals a room in the scrolling list without moving other links", () => {
  const { body, emit } = page("en");
  const rooms = new Element("div", { class: "nav-rooms" });
  const list = new Element("ul", { class: "scroll" });
  const other = new Element("a");
  rooms.append(other, list);
  body.append(rooms);
  const revealed = [];
  for (const link of [other, new Element("a"), new Element("a")]) {
    if (link !== other) list.replaceChildren(new Element("li", {}, link));
    link.scrollIntoView = ({ block, inline }) => revealed.push([link === other, block, inline]);
    emit("focusin", { target: link });
  }
  assert.deepEqual(revealed, [[false, "nearest", "nearest"], [false, "nearest", "nearest"]]);
});

test("the first poll and later polls ignore only clock labels, not instants or other content", () => {
  for (const section of ["requests", "chat", "tasks", "approvals"]) {
    const markup = (left, ago, expiry = 4200000, at = 1000, text = "waiting") =>
      `<time data-remaining="${expiry}">${left}</time><p>${text}</p><time data-ms="${at}">${ago}</time>`;
    const ui = page("en", false, { section, initial: markup("2 min left", "Just now") });
    const swap = (serverResponse) => {
      const detail = {
        requestConfig: { elt: ui.live }, target: ui.live, shouldSwap: true, serverResponse,
      };
      ui.emit("htmx:beforeSwap", { detail });
      return detail.shouldSwap;
    };
    assert.equal(swap(markup("1 min left", "1 min ago")), false);
    assert.equal(swap(markup("1 min left", "1 min ago", 4200001)), true);
    assert.equal(swap(markup("Less than 1 min left", "2 min ago", 4200001)), false);
    assert.equal(swap(markup("Less than 1 min left", "2 min ago", 4200001, 1001)), true);
    assert.equal(swap(markup("Less than 1 min left", "2 min ago", 4200001, 1001, "changed")), true);
    assert.equal(swap('<time data-elapsed="1000"></time>'), true);
    assert.equal(swap('<time data-elapsed="2000"></time>'), true);
  }
});

test("waiting requests count down locally without swapping the preview or changing its state", () => {
  for (const lang of ["ko", "en"]) {
    const ui = page(lang, false, { section: "requests" });
    const time = new Element("time", { "data-remaining": "4200000" });
    const markup = '<time data-remaining="4200000"></time>';
    const swap = (serverResponse) => {
      const detail = {
        requestConfig: { elt: ui.live }, target: ui.live, shouldSwap: true, serverResponse,
      };
      ui.emit("htmx:beforeSwap", { detail });
      return detail.shouldSwap;
    };
    assert.equal(swap(markup), true);
    ui.live.append(time);
    ui.emit("htmx:afterSwap", { detail: { target: ui.live } });
    assert.equal(time.textContent, lang === "ko" ? "1시간 10분 남음" : "1 hr 10 min left");
    for (const [now, ko, en] of [
      [600_000, "1시간 0분 남음", "1 hr 0 min left"],
      [4_080_000, "2분 남음", "2 min left"],
      [4_140_000, "1분 남음", "1 min left"],
      [4_199_999, "1분 미만 남음", "Less than 1 min left"],
      [4_260_000, "1분 미만 남음", "Less than 1 min left"],
    ]) {
      ui.clock.now = now;
      for (const tick of ui.intervals) tick();
      assert.equal(time.textContent, lang === "ko" ? ko : en);
      assert.equal(swap(markup), false);
    }
    assert.equal(swap('<time data-ms="4200000"></time>'), true);
  }
});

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

test("a clock time gets its date over midnight without a swap, on the timer or on return", () => {
  const written = Object.getOwnPropertyDescriptor(Element.prototype, "textContent");
  for (const [lang, today, later] of [
    ["ko", "오후 3:51", "12. 30. 오후 3:51"], ["en", "3:51 PM", "12/30, 3:51 PM"],
  ]) {
    for (const catchUp of ["timer", "return"]) {
      const ui = page(lang);
      const tick = () => ui.intervals.forEach((run) => run());
      const back = () => ui.emit("visibilitychange", {});
      // Local times, so the day changes at the same point in every time zone.
      ui.clock.now = new Date(2026, 11, 30, 23, 59, 50).getTime();
      const at = new Date(2026, 11, 30, 15, 51).getTime();
      const time = new Element("time", { "data-ms": String(at) });
      let writes = 0;
      Object.defineProperty(time, "textContent", {
        get: written.get,
        set(value) {
          writes += 1;
          written.set.call(this, value);
        },
      });
      const text = () => time.textContent.replace(/\s/g, " ");
      ui.live.append(time);
      ui.emit("htmx:afterSwap", { detail: { target: ui.live } });
      assert.equal(text(), today);
      tick();
      back();
      assert.equal(writes, 1, "an unchanged time is not written again");

      ui.clock.now = new Date(2026, 11, 31, 0, 0, 5).getTime();
      ui.document.hidden = true;
      tick();
      back();
      assert.equal(text(), today, "nothing is written while nobody is looking");
      ui.document.hidden = false;
      if (catchUp === "timer") tick();
      else back();
      assert.equal(text(), later);
      assert.equal(writes, 2);
    }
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

test("the results of the others stay when the daemon answers again", () => {
  const ui = page();
  const xhr = ui.press(1);
  const link = new Element("a", { href: "/s/key/task?id=t-1" }, "작업 보기");
  const off = () => new Element("span", { "data-was-off": "" }, "데몬이 꺼져 있어서 못 보냈어.");
  ui.result.replaceChildren(new Element("ul", {},
    new Element("li", {}, "맡겼어. ", link), new Element("li", {}, off()), new Element("li", {}, off())));
  ui.answer(ui.composer, xhr, 200);
  ui.answer(ui.live, ui.poll(), 200);
  assert.equal(ui.result.querySelector("a[href]"), link);
  assert.match(ui.said(), /맡겼어\. 작업 보기/);
  assert.equal(ui.said().match(/아까 누른 글은/g).length, 2);
});

test("passing on, a press counts a second after the question was painted", () => {
  const ui = page("ko", false, { passing: true });
  const form = ui.document.getElementById("pass-send");
  const button = form.querySelector("button");
  const passed = ui.document.getElementById("pass-result");
  const submit = (at, value = "send") => {
    ui.emit("pointerdown", { target: button, timeStamp: at });
    return !ui.emit("submit", {
      target: form, submitter: { value }, timeStamp: at + 5_000,
      preventDefault() {
        this.prevented = true;
      },
    }).prevented;
  };
  assert.equal(submit(9_000), false, "made before it was on screen");
  ui.clock.now = 10_000;
  ui.paint();
  assert.equal(submit(10_999), false);
  assert.match(passed.textContent.replaceAll("\u00a0", " "), /너무 빨랐어/);
  assert.ok(passed.querySelector("[data-question]"));
  assert.ok(submit(11_100, "edit"), "going back is no answer");
  assert.equal(submit(11_500), false, "clicking on starts it over");
  assert.ok(submit(12_500));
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

/** The picker of a chat page. New markup selects its first option, which chooses nobody. */
class Picker extends Element {
  constructor(...agents) {
    super("select", { id: "agent", "data-poll": "" });
    this.tagName = "SELECT";
    this.fill(agents);
  }
  get options() {
    return this.children;
  }
  get value() {
    return this.chosen?.value ?? "";
  }
  set value(value) {
    this.chosen = this.children.find((option) => option.value === value);
  }
  fill(agents) {
    const options = ["", ...agents].map((value) => Object.assign(new Element("option"), { value }));
    this.replaceChildren(...options);
    this.chosen = options[0];
  }
}

/** A page whose picker offers `agents`, with a draft and `chosen` picked by the reader. */
function picking(agents, chosen, lang) {
  const ui = page(lang);
  const picker = new Picker(...agents);
  picker.form = ui.composer;
  ui.composer.append(picker);
  const prompt = ui.composer.elements.prompt;
  prompt.value = "draft";
  const form = ui.document.getElementById("form-id");
  /** A refresh of the picker, as htmx makes it. */
  const refresh = (...now) => {
    const detail = {
      requestConfig: { elt: picker }, target: picker, shouldSwap: true, serverResponse: now.join(),
    };
    ui.emit("htmx:beforeSwap", { detail });
    if (!detail.shouldSwap) return;
    picker.fill(now);
    ui.emit("htmx:afterSwap", { detail: { target: picker } });
  };
  const pick = (agent) => {
    picker.value = agent;
    ui.emit("change", { target: picker });
  };
  if (chosen) pick(chosen);
  /** The server's answer to a press with the question, whose id confirms it. */
  const asked = (confirm) => {
    form.value = confirm;
    ui.question(ui.clock.now);
  };
  let submitted = 0;
  ui.composer.requestSubmit = () => (submitted += 1);
  /** Whether each way to send gets as far as a request. */
  const ways = () => {
    const before = submitted;
    ui.emit("keydown", {
      key: "Enter", ctrlKey: true, target: prompt, timeStamp: ui.clock.now, preventDefault() {},
    });
    return {
      button: !ui.button.disabled,
      shortcut: submitted > before,
      request: ui.press(ui.clock.now) !== null,
    };
  };
  const note = () => ui.document.getElementById("agent-note").textContent.replaceAll("\u00a0", " ");
  return { ...ui, picker, prompt, form, refresh, pick, asked, ways, note };
}

/** A room's page: a box for each of `agents`, with a draft and `wanted` ticked by the reader. */
function ticking(agents, wanted, lang) {
  const ui = page(lang, false, { room: agents });
  const group = ui.document.getElementById("agents");
  /** New markup, in which no box is ever ticked. */
  const fill = (now) => group.replaceChildren(...now.map(box));
  const prompt = ui.composer.elements.prompt;
  prompt.value = "draft";
  const form = ui.document.getElementById("form-id");
  const refresh = (...now) => {
    const detail = {
      requestConfig: { elt: group }, target: group, shouldSwap: true, serverResponse: now.join(),
    };
    ui.emit("htmx:beforeSwap", { detail });
    if (!detail.shouldSwap) return;
    fill(now);
    ui.emit("htmx:afterSwap", { detail: { target: group } });
  };
  const boxOf = (agent) => group.children.find((box) => box.value === agent);
  const tick = (agent, on = true) => {
    boxOf(agent).checked = on;
    ui.emit("change", { target: boxOf(agent) });
  };
  for (const agent of wanted) tick(agent);
  const now = () => group.children.filter((box) => box.checked).map((box) => box.value);
  /** The server's answer to a press. */
  const told = (...marks) => {
    ui.result.replaceChildren(
      ...marks.map((agent) => new Element("span", { "data-done": agent })));
    ui.emit("htmx:afterSwap", { detail: { target: ui.result } });
  };
  let submitted = 0;
  ui.composer.requestSubmit = () => (submitted += 1);
  const ways = () => {
    const before = submitted;
    ui.emit("keydown", {
      key: "Enter", ctrlKey: true, target: prompt, timeStamp: ui.clock.now, preventDefault() {},
    });
    return {
      button: !ui.button.disabled,
      shortcut: submitted > before,
      request: ui.press(ui.clock.now) !== null,
    };
  };
  const note = () => ui.document.getElementById("agent-note").textContent.replaceAll("\u00a0", " ");
  return { ...ui, group, form, prompt, refresh, box: boxOf, tick, now, told, ways, note };
}

const SHUT = { button: false, shortcut: false, request: false };
const OPEN = { button: true, shortcut: true, request: true };

test("when the chosen agent is gone, nothing is chosen or sent until the reader picks", () => {
  for (const [lang, said] of [
    ["ko", /고른 비서가 목록에서 빠졌어\. 받을 비서를 다시 골라/],
    ["en", /no longer available here\. Choose one again/],
  ]) {
    const ui = picking(["echo", "duet"], "duet", lang);
    ui.refresh("echo");
    assert.equal(ui.picker.value, "");
    assert.equal(ui.prompt.value, "draft");
    assert.match(ui.note(), said);
    assert.deepEqual(ui.ways(), SHUT);
    ui.refresh("echo", "muse");
    assert.equal(ui.picker.value, "", "the next refresh does not choose either");
    assert.deepEqual(ui.ways(), SHUT);
    ui.pick("echo");
    assert.equal(ui.note(), "");
    assert.deepEqual(ui.ways(), OPEN);
  }
});

test("the page script asks for the picker's refreshes, and only while the page is seen", () => {
  const ui = picking(["echo"]);
  const tick = () => ui.intervals.forEach((run) => run());
  ui.document.hidden = true;
  tick();
  assert.deepEqual(ui.triggered, []);
  ui.document.hidden = false;
  tick();
  assert.deepEqual(ui.triggered, [[ui.picker, "nunchi-agents"]]);
});

test("without htmx the timer does nothing", () => {
  const ui = page("ko", false, { loaded: false });
  ui.composer.append(new Picker("echo"));
  for (const tick of ui.intervals) tick();
  assert.deepEqual(ui.triggered, []);
});

test("an agent that comes back is not chosen again by itself", () => {
  const ui = picking(["echo", "duet"], "duet");
  ui.refresh();
  assert.match(ui.note(), /맡길 비서가 없어/);
  ui.refresh("echo", "duet");
  assert.equal(ui.picker.value, "");
  assert.match(ui.note(), /다시 골라/);
  assert.deepEqual(ui.ways(), SHUT);
});

test("a refresh that still has the chosen agent changes nothing", () => {
  const ui = picking(["echo", "duet"], "duet");
  ui.press(1);
  ui.asked("confirm");
  ui.refresh("duet", "muse", "echo");
  assert.equal(ui.picker.value, "duet");
  assert.equal(ui.note(), "");
  assert.ok(ui.result.querySelector("[data-question]"));
  assert.equal(ui.form.value, "confirm");
  ui.clock.now += 1000;
  assert.deepEqual(ui.ways(), OPEN);
});

test("a question goes with the agent it was about, and so does its confirming id", () => {
  for (const leave of [(ui) => ui.refresh("echo"), (ui) => ui.pick("echo")]) {
    const ui = picking(["echo", "duet"], "duet");
    ui.form.value = "first";
    ui.press(1);
    ui.asked("confirm");
    leave(ui);
    assert.equal(ui.result.querySelector("[data-question]"), null);
    assert.equal(ui.form.value, "first");
    assert.match(ui.said(), /이번에는 안 보냈어.*전에 맡겼을 수/);
    ui.pick("echo");
    assert.ok(ui.press(ui.clock.now), "nothing is left to be read for a second");
  }
});

test("a question that arrives after its agent has gone is not shown", () => {
  for (const next of [null, "echo"]) {
    const ui = picking(["echo", "duet"], "duet");
    ui.form.value = "first";
    ui.press(1);
    ui.refresh("echo");
    if (next) ui.pick(next);
    ui.asked("confirm");
    assert.equal(ui.result.querySelector("[data-question]"), null);
    assert.equal(ui.form.value, "first");
    if (!next) ui.pick("echo");
    assert.ok(ui.press(ui.clock.now));
  }
});

test("with no agent to pick, the button is shut and says why", () => {
  const ui = picking([]);
  ui.refresh();
  assert.match(ui.note(), /맡길 비서가 없어/);
  assert.deepEqual(ui.ways(), SHUT);
});

test("no agent is chosen for the reader, however many there are and whenever they appear", () => {
  for (const [first, then] of [[[], ["echo"]], [[], ["echo", "duet"]], [["echo"], ["duet", "echo"]]]) {
    const ui = picking(first);
    const nobody = () => {
      assert.equal(ui.picker.value, "");
      assert.equal(ui.press(ui.clock.now), null);
    };
    nobody();
    ui.refresh(...then);
    nobody();
    assert.equal(ui.note(), "", "nothing is wrong yet");
    assert.ok(!ui.button.disabled, "pressing it shows where to choose");
    ui.pick("echo");
    assert.deepEqual(ui.ways(), OPEN);
  }
});

test("a choice the browser restored is not the reader's, a page that comes back whole has it", () => {
  const ui = picking(["echo", "duet"]);
  ui.picker.value = "duet";
  ui.emit("pageshow", { persisted: false });
  assert.equal(ui.picker.value, "");
  assert.equal(ui.prompt.value, "draft");
  assert.equal(ui.press(ui.clock.now), null);
  const whole = picking(["echo", "duet"], "duet");
  whole.emit("pageshow", { persisted: true });
  assert.equal(whole.picker.value, "duet");
  assert.deepEqual(whole.ways(), OPEN);
});

test("the choice stays after a send", () => {
  const ui = picking(["echo", "duet"], "duet");
  assert.ok(ui.press(1));
  ui.went();
  assert.equal(ui.prompt.value, "");
  ui.refresh("echo", "duet", "muse");
  assert.equal(ui.picker.value, "duet");
});

test("no box is ticked for the reader, and pressing with none says what to do", () => {
  for (const [lang, said] of [["ko", /받을 비서를 하나 이상 골라/], ["en", /at least one assistant/]]) {
    for (const [first, then] of [[[], ["echo"]], [[], ["echo", "duet"]], [["echo"], ["duet", "echo"]]]) {
      const ui = ticking(first, [], lang);
      ui.refresh(...then);
      assert.deepEqual(ui.now(), []);
      assert.equal(ui.note(), "", "nothing is wrong yet");
      assert.ok(!ui.button.disabled);
      assert.equal(ui.press(ui.clock.now), null);
      assert.match(ui.note(), said);
      assert.equal(ui.prompt.value, "draft");
      ui.tick("echo");
      assert.equal(ui.note(), "");
      assert.deepEqual(ui.ways(), OPEN);
      ui.tick("echo", false);
      assert.equal(ui.press(ui.clock.now), null);
    }
  }
  const nobody = ticking(["echo"], []);
  nobody.refresh();
  assert.match(nobody.note(), /맡길 비서가 없어/);
  assert.deepEqual(nobody.ways(), SHUT);
});

test("a refresh and a send keep the reader's ticks and make no others", () => {
  const ui = ticking(["echo", "duet", "muse"], ["duet", "muse"]);
  ui.box("echo").checked = true;
  ui.refresh("muse", "duet", "echo");
  assert.deepEqual(ui.now(), ["muse", "duet"], "a tick nobody made is not kept");
  assert.equal(ui.note(), "");
  assert.ok(ui.press(1));
  ui.went();
  ui.refresh("duet", "muse");
  assert.deepEqual(ui.now(), ["duet", "muse"]);
  assert.deepEqual(ui.ways(), OPEN);
});

test("ticks the browser restored are not the reader's, a page that comes back whole has them", () => {
  const ui = ticking(["echo", "duet"], []);
  ui.box("duet").checked = true;
  ui.emit("pageshow", { persisted: false });
  assert.deepEqual(ui.now(), []);
  assert.equal(ui.prompt.value, "draft");
  assert.equal(ui.press(ui.clock.now), null);
  const whole = ticking(["echo", "duet"], ["duet"]);
  whole.emit("pageshow", { persisted: true });
  assert.deepEqual(whole.now(), ["duet"]);
  assert.deepEqual(whole.ways(), OPEN);
});

test("a ticked assistant that disappears is unticked, said, and not ticked again", () => {
  const ui = ticking(["echo", "duet"], ["echo", "duet"]);
  ui.refresh("echo");
  assert.deepEqual(ui.now(), ["echo"]);
  assert.match(ui.note(), /목록에서 빠졌어.*골라진 비서에게만/);
  assert.deepEqual(ui.ways(), OPEN);
  ui.refresh("echo", "duet");
  assert.deepEqual(ui.now(), ["echo"]);
  assert.match(ui.note(), /목록에서 빠졌어/);
  ui.refresh("duet");
  assert.deepEqual(ui.now(), []);
  assert.match(ui.note(), /다시 골라/);
  assert.deepEqual(ui.ways(), SHUT);
  ui.tick("duet");
  assert.equal(ui.note(), "");
  assert.deepEqual(ui.ways(), OPEN);
});

test("a question about a set goes with any change of it, and only then", () => {
  for (const [change, kept] of [
    [(ui) => ui.refresh("echo"), false],
    [(ui) => ui.tick("muse"), false],
    [(ui) => ui.tick("duet", false), false],
    [(ui) => ui.refresh("duet", "echo"), true],
  ]) {
    const ui = ticking(["echo", "duet", "muse"], ["echo", "duet"]);
    ui.form.value = "first";
    ui.press(1);
    ui.form.value = "confirm";
    ui.question(ui.clock.now);
    change(ui);
    assert.equal(Boolean(ui.result.querySelector("[data-question]")), kept);
    assert.equal(ui.form.value, kept ? "confirm" : "first");
    if (!kept) assert.match(ui.said(), /이번에는 안 보냈어/);
  }
});

test("a question that arrives after its set changed is not shown", () => {
  const ui = ticking(["echo", "duet"], ["echo", "duet"]);
  ui.form.value = "first";
  ui.press(1);
  ui.refresh("echo");
  ui.form.value = "confirm";
  ui.question(ui.clock.now);
  assert.equal(ui.result.querySelector("[data-question]"), null);
  assert.equal(ui.form.value, "first");
});

test("after a partial send only the ones that did not get it stay ticked", () => {
  const ui = ticking(["echo", "duet", "muse"], ["echo", "duet"]);
  ui.press(1);
  ui.told("echo");
  assert.deepEqual(ui.now(), ["duet"]);
  assert.equal(ui.prompt.value, "draft");
  assert.deepEqual(ui.ways(), OPEN);
  ui.refresh("duet", "echo");
  assert.deepEqual(ui.now(), ["duet"]);
  ui.told("duet");
  assert.equal(ui.press(ui.clock.now), null);
  const all = ticking(["echo", "duet"], ["echo", "duet"]);
  all.told();
  assert.deepEqual(all.now(), ["echo", "duet"]);
});

/** What the page asked the server to take as seen, with what was still in it at that moment. */
function acknowledged(ui) {
  const seen = [];
  const push = ui.triggered.push;
  ui.triggered.push = (call) => {
    if (call[1] === "nunchi-seen") seen.push([ui.prompt.value, ui.now?.() ?? null]);
    return push.call(ui.triggered, call);
  };
  return seen;
}

const ROOM = () => ticking(["echo", "duet"], ["echo", "duet"]);
const ONE = () => picking(["echo", "duet"], "duet");

test("an answer is acknowledged once, after what would send it again is gone", () => {
  const both = ["echo", "duet"];
  for (const [make, marks, meanwhile, text, left] of [
    [ONE, [], () => {}, "", null],
    [ONE, [], (ui) => (ui.prompt.value = "other"), "other", null],
    [ROOM, [], () => {}, "", both],
    [ROOM, [], (ui) => (ui.prompt.value = "other"), "other", both],
    [ROOM, [], (ui) => ui.tick("echo", false), "", ["duet"]],
    [ROOM, ["echo"], () => {}, "draft", ["duet"]],
    [ROOM, ["echo"], (ui) => (ui.prompt.value = "other"), "other", ["duet"]],
    [ROOM, ["echo"], (ui) => ui.tick("echo", false), "draft", ["duet"]],
    [ROOM, ["echo"], (ui) => both.forEach((agent) => ui.tick(agent, false)), "draft", []],
  ]) {
    for (const hidden of [false, true]) {
      const ui = make();
      const seen = acknowledged(ui);
      const back = () => ui.emit("visibilitychange", {});
      assert.ok(ui.press(1));
      meanwhile(ui);
      ui.document.hidden = hidden;
      const ack = ui.went(...marks);
      if (hidden) {
        assert.deepEqual(seen, [], "nobody has seen it");
        ui.document.hidden = false;
        back();
      }
      assert.deepEqual(seen, [[text, left]]);
      back();
      assert.equal(seen.length, 1, "it is on its way");
      ui.answer(ack, {}, 204);
      back();
      back();
      assert.equal(seen.length, 1, "it has arrived");
    }
  }
});

test("an acknowledgement that failed goes again at the next return to the tab", () => {
  for (const status of [0, 503]) {
    const ui = ROOM();
    const seen = acknowledged(ui);
    ui.press(1);
    const ack = ui.went();
    ui.answer(ack, {}, status);
    assert.equal(seen.length, 1);
    ui.emit("visibilitychange", {});
    assert.equal(seen.length, 2);
    ui.answer(ack, {}, 204);
    ui.emit("visibilitychange", {});
    assert.equal(seen.length, 2);
  }
});

test("pressing again before the acknowledgement went leaves the first send asked about", () => {
  const ui = ROOM();
  const seen = acknowledged(ui);
  ui.press(1);
  ui.document.hidden = true;
  ui.went();
  ui.document.hidden = false;
  ui.prompt.value = "draft";
  assert.ok(ui.press(2));
  ui.question(3);
  ui.emit("visibilitychange", {});
  assert.deepEqual(seen, []);
  assert.ok(ui.result.querySelector("[data-question]"));
});

test("a page that arrives with its answer acknowledges it once somebody looks", () => {
  for (const hidden of [false, true]) {
    const ui = page("ko", false, { arrived: true, hidden });
    const seen = () => ui.triggered.filter(([, name]) => name === "nunchi-seen").length;
    assert.equal(seen(), hidden ? 0 : 1);
    ui.document.hidden = false;
    ui.emit("visibilitychange", {});
    assert.equal(seen(), 1);
    ui.answer(ui.document.querySelector("[data-ack]"), {}, 204);
    ui.emit("visibilitychange", {});
    assert.equal(seen(), 1);
  }
});

test("the picker is asked for once when a return, a recovery and the timer meet", () => {
  const steps = {
    tick: (ui) => ui.intervals.forEach((run) => run()),
    back: (ui) => ui.emit("visibilitychange", {}),
    recovered: (ui) => ui.answer(ui.live, ui.poll(), 200),
  };
  const asked = (ui) => ui.triggered.splice(0).filter(([, name]) => name === "nunchi-agents").length;
  for (const order of [
    ["tick", "recovered"], ["recovered", "tick"], ["back", "recovered", "tick"],
    ["back", "tick", "recovered"], ["recovered", "back", "tick"],
  ]) {
    // The boxes of a room are asked for in the same way.
    for (const ui of [picking([]), ticking([], [])]) {
      ui.button.setAttribute("data-offline", "");
      steps.tick(ui);
      assert.equal(asked(ui), 0, "nobody would answer");
      ui.clock.now += 3000;
      for (const step of order) steps[step](ui);
      assert.equal(asked(ui), 1, order.join());
      ui.clock.now += 3000;
      steps.tick(ui);
      assert.equal(asked(ui), 1, "and again at the next turn");
      ui.clock.now += 3000;
      steps.back(ui);
      steps.tick(ui);
      assert.equal(asked(ui), 1, "a return with the daemon on");
    }
  }
});

test("the picker is not asked for while the daemon is off, however the page began", () => {
  const nav = new Element("nav", { "data-poll": "" });
  // The boxes of a room follow the same rule.
  const pages = [() => picking(["echo"]), () => ticking(["echo"], [])];
  for (const [offline, make] of [false, true].flatMap((off) => pages.map((make) => [off, make]))) {
    const ui = make();
    const asked = () => ui.triggered.splice(0).filter(([, name]) => name === "nunchi-agents").length;
    /** The timer's next turn, and what the polled regions then hear. */
    const turn = (status, regions = [nav, ui.live]) => {
      ui.clock.now += 3000;
      for (const run of ui.intervals) run();
      for (const region of regions) ui.answer(region, ui.poll(region), status);
      return asked();
    };
    if (offline) {
      ui.button.setAttribute("data-offline", "");
      assert.equal(turn(503), 0);
      assert.equal(turn(200), 1);
    }
    assert.equal(turn(200), 1);
    assert.equal(turn(503), 1, "this one finds out");
    assert.equal(turn(503), 0);
    ui.emit("visibilitychange", {});
    assert.equal(turn(503), 0);
    assert.equal(turn(200), 1, "one for the recovery");
    assert.equal(turn(200), 1, "and then every turn");
    // Its own failure holds it only until another region is answered.
    assert.equal(turn(503, [ui.picker ?? ui.group]), 1);
    assert.equal(turn(200, [nav]), 1);
    assert.equal(turn(200), 1);
  }
});
