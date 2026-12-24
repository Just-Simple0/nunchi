// Keeps polled regions from disturbing what the reader is doing. htmx does the requests.
"use strict";

const clock = new Intl.DateTimeFormat("ko-KR", { hour: "numeric", minute: "2-digit" });
const dated = new Intl.DateTimeFormat("ko-KR", {
  month: "numeric",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
});

function writeTimes(root) {
  const today = new Date().toDateString();
  for (const element of root.querySelectorAll("time[data-ms]")) {
    const at = new Date(Number(element.dataset.ms));
    element.dateTime = at.toISOString();
    element.textContent = (at.toDateString() === today ? clock : dated).format(at);
  }
}

const atBottom = () =>
  innerHeight + scrollY >= document.documentElement.scrollHeight - 48;
const toBottom = () => scrollTo(0, document.documentElement.scrollHeight);

// The last response swapped into each region: an identical one is not swapped again, so
// focus and text selection stay where they are.
const shown = new WeakMap();
let keep = null;

// A response and what the page drew from the same markup, written the same way.
function normal(markup) {
  const template = document.createElement("template");
  template.innerHTML = markup;
  return template.innerHTML;
}

// What the page arrived with counts as swapped, so an unchanged first answer keeps the
// reader's selection. Read before the script writes anything into the regions.
for (const region of document.querySelectorAll("[data-poll]")) {
  shown.set(region, normal(region.innerHTML));
}

/** What the reader is looking at, so the next swap can put it back. */
function reading(region) {
  if (atBottom()) return { bottom: true };
  const first = [...region.querySelectorAll("li[id]")].find(
    (item) => item.getBoundingClientRect().bottom > 0,
  );
  return first ? { id: first.id, top: first.getBoundingClientRect().top } : null;
}

// Tell the stylesheet how much of the viewport the sticky banner and composer take.
for (const [property, id] of [["--banner-space", "connection"], ["--composer-space", "composer"]]) {
  const element = document.getElementById(id);
  if (!element) continue;
  new ResizeObserver(() =>
    document.documentElement.style.setProperty(property, element.offsetHeight + "px"),
  ).observe(element);
}

document.addEventListener("htmx:beforeSwap", ({ detail }) => {
  const target = detail.target;
  if (!detail.requestConfig.elt.hasAttribute("data-poll")) return;
  // A region that only holds a notice always shows the latest one, so it cannot go on
  // saying the daemon is off after that stopped being true.
  if (target.id === "live" && !haveRead && [503, 504].includes(detail.xhr.status)) {
    detail.shouldSwap = true;
    detail.isError = false;
  }
  if (!detail.shouldSwap) return;
  // An open select must not be rebuilt under the pointer.
  const busy = target.tagName === "SELECT" && target.value && document.activeElement === target;
  const next = normal(detail.serverResponse);
  if (busy || shown.get(target) === next) {
    detail.shouldSwap = false;
    return;
  }
  shown.set(target, next);
  if (target.tagName === "SELECT") keep = { value: target.value };
  else if (target.hasAttribute("data-stick")) keep = reading(target);
});

document.addEventListener("htmx:afterSwap", ({ detail }) => {
  const target = detail.target;
  writeTimes(document);
  if (target.tagName === "SELECT" && keep?.value) {
    if ([...target.options].some((option) => option.value === keep.value)) {
      target.value = keep.value;
    }
  } else if (target.hasAttribute("data-stick") && keep) {
    if (keep.bottom) toBottom();
    else {
      const item = document.getElementById(keep.id);
      if (item) scrollBy(0, item.getBoundingClientRect().top - keep.top);
    }
  }
  keep = null;
});

// In the messages below "_" joins words that must stay on one line, and backticks mark a
// command.
const bound = (text) => text.replaceAll("_", "\u00a0");

// The banner says one thing, worked out from how the latest polled request went. Nothing
// from earlier requests is kept, so no message outlives what it describes.
let latest = { sent: 0, reachable: true, status: 200, daemon: "ok" };
let requests = 0;

// Whether the log on screen is something the daemon actually sent.
let haveRead = Boolean(document.querySelector("#live[data-read]"));

/** What an answer says about the daemon. */
function daemonState(xhr) {
  if (xhr.status === 503 || xhr.getResponseHeader("nunchi-unread") === "off") return "off";
  return xhr.status === 504 ? "silent" : "ok";
}

function banner() {
  const region = document.getElementById("live");
  // A region holding only a notice already says how the daemon is.
  const said = region && !haveRead;
  const { reachable, status, daemon } = latest;
  if (!reachable) return "대시보드 서버에 연결할 수 없어. `nunchi web`이 켜져_있는지 확인해.";
  if ([401, 403, 404].includes(status)) {
    return "다시_로그인해야 해. `nunchi web`이 알려_준 새 주소를 열어.";
  }
  if (status >= 400 && daemon === "ok") return "요청을 처리하지 못했어 (" + status + ").";
  if (said || daemon === "ok") return "";
  const last = region ? " 보이는 내용은 마지막으로 받은_거야." : "";
  return daemon === "off"
    ? "데몬이 꺼져 있어." + last + " 터미널에서 `nunchi daemon`을_켜."
    : "데몬이 답하지 않아." + last + " 다시_켜면 진행 중인 일이 끊길_수_있어.";
}

function showBanner() {
  const element = document.getElementById("connection");
  const message = banner();
  if ((element.dataset.message ?? "") !== message) {
    element.dataset.message = message;
    element.replaceChildren(
      ...bound(message)
        .split("`")
        .map((part, index) =>
          index % 2
            ? Object.assign(document.createElement("code"), { className: "cmd", textContent: part })
            : part,
        ),
    );
  }
  element.hidden = !message;
}

/** Takes the outcome of a polled request unless a later one has already answered. */
function heard(xhr, outcome) {
  if (xhr.sent < latest.sent) return;
  latest = { sent: xhr.sent, ...outcome };
  showBanner();
}

// Sends without a confirmed answer: the form id each went out under, with a digest of its
// text. Every tab of this dashboard shares them and they outlive a tab, so that neither
// coming back, reloading nor typing the text again hands the task over twice unnoticed.
const UNANSWERED = "nunchi-unanswered";
// As many forms as the server remembers. It warns about an older one by itself.
const KEPT = 256;

function digest(text) {
  let hash = 0;
  for (const character of text) hash = Math.imul(hash, 31) + character.codePointAt(0);
  return hash;
}

const unanswered = () => JSON.parse(localStorage.getItem(UNANSWERED) ?? "{}");
const remember = (entries) =>
  localStorage.setItem(UNANSWERED, JSON.stringify(Object.fromEntries(entries.slice(-KEPT))));

/** Gives a box holding unanswered text the id it was sent with, so that pressing again
 * repeats that send instead of making a second task. Other text gets its own id back. */
function adopt() {
  const form = document.getElementById("composer");
  if (!form) return;
  const field = form.elements.form;
  const sent = digest(form.elements.prompt.value);
  const all = unanswered();
  if (all[field.value] === sent) return;
  const id = Object.keys(all).find((id) => all[id] === sent);
  if (id) {
    field.dataset.own ??= field.value;
    field.value = id;
    complain("이 글은 이미 보냈을_수_있어. 다시_눌러도 두_번_보내지_않아.");
  } else if (field.dataset.own) {
    field.value = field.dataset.own;
    delete field.dataset.own;
    document.getElementById("send-result").textContent = "";
  }
}

addEventListener("pageshow", adopt);
document.addEventListener("input", (event) => {
  if (event.target.id === "prompt") adopt();
});

let sentText = null;

document.addEventListener("htmx:beforeRequest", (event) => {
  const { elt: element, xhr } = event.detail;
  xhr.sent = ++requests;
  if (element.hasAttribute("data-poll") && document.hidden) event.preventDefault();
  if (element.id === "composer") {
    sentText = element.elements.prompt.value;
    remember(
      Object.entries({ ...unanswered(), [element.elements.form.value]: digest(sentText) }),
    );
    document.getElementById("send-result").textContent = "보내는 중…";
    // Not `disabled`: that would drop the focus. htmx drops a second submit by itself.
    element.querySelector("button").setAttribute("aria-disabled", "true");
  }
});

document.addEventListener("htmx:sendError", ({ detail }) => {
  if (detail.elt.id === "composer") {
    complain("연결이 끊겼어. 다시_눌러도 두_번_보내지_않아.");
  } else {
    heard(detail.xhr, { reachable: false, status: 0, daemon: "ok" });
  }
});

/** Says beside the button that something went wrong, as the server's own answers do. */
function complain(message) {
  const text = Object.assign(document.createElement("span"), {
    className: "error-text",
    textContent: bound(message),
  });
  document.getElementById("send-result").replaceChildren(text);
}

/** Points from a closed composer to the notice that says why it stays closed. */
function explain() {
  if (!document.querySelector("#composer button[data-offline]")) return;
  complain("지금은 못_보내. 위_안내를_확인해.");
}

/** Opens a composer that was drawn while the daemon could not be read. */
function reopen() {
  const button = document.querySelector("#composer button[data-offline]");
  if (!button) return;
  button.disabled = false;
  button.removeAttribute("data-offline");
  document.getElementById("send-result").textContent = "";
  const picker = document.getElementById("agent");
  if (picker) htmx.trigger(picker, "refresh");
}

document.addEventListener("htmx:afterRequest", ({ detail }) => {
  const { elt: element, xhr } = detail;
  const status = xhr.status;
  if (element.id === "composer") {
    element.querySelector("button").removeAttribute("aria-disabled");
    if (status === 200 && !xhr.getResponseHeader("nunchi-unconfirmed")) {
      const sent = detail.requestConfig.parameters.form;
      remember(Object.entries(unanswered()).filter(([id]) => id !== sent));
    } else if (status && status !== 200) {
      // Unanswered is not refused: the daemon may still take the task.
      complain(status === 504 ? "보냈는지 확인하지 못했어. 작업_목록을 먼저 확인해." : "못_보냈어.");
    }
    return;
  }
  if (!status) return;
  // The latest answer for the log decides: what was read, or a notice saying it was not.
  const answered = element.id === "live" && status === 200;
  const read = answered && !xhr.getResponseHeader("nunchi-unread");
  if (answered) haveRead = read;
  heard(xhr, { reachable: true, status, daemon: daemonState(xhr) });
  if (read) reopen();
  else if (answered) explain();
});

document.addEventListener("sent", () => {
  const prompt = document.getElementById("prompt");
  // Keep whatever was typed while the request was on its way.
  if (prompt.value === sentText) prompt.value = "";
  toBottom();
  htmx.trigger("#live", "refresh");
});

document.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && event.target.id === "prompt") {
    event.preventDefault();
    const form = event.target.form;
    if (!form.querySelector("button").disabled) form.requestSubmit();
  }
});

document.addEventListener("visibilitychange", () => {
  if (document.hidden) return;
  for (const element of document.querySelectorAll("[data-poll]")) {
    htmx.trigger(element, "refresh");
  }
});

writeTimes(document);
if (document.querySelector("[data-stick]")) toBottom();
