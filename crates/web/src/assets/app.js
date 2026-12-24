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
  if (!detail.requestConfig.elt.hasAttribute("data-poll") || !detail.shouldSwap) return;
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

// What is wrong with each region, shown until that region answers again.
const problems = new Map();

// In the messages below "_" joins words that must stay on one line, and backticks mark a
// command.
const bound = (text) => text.replaceAll("_", "\u00a0");
const UNREACHABLE = "대시보드 서버에 연결할 수 없어. `nunchi web`이 켜져_있는지 확인해.";

// Whether the log on screen is something the daemon actually sent.
let haveRead = Boolean(document.querySelector("#live[data-read]"));

function daemonOff() {
  if (haveRead) {
    return "데몬이 꺼져 있어. 보이는 내용은 마지막으로 받은_거야. `nunchi daemon`을 켜면 이어서 보여_줄게.";
  }
  // A page drawn without the daemon already says so.
  return document.querySelector("[data-daemon-off]")
    ? ""
    : "데몬이 꺼져 있어. 터미널에서 `nunchi daemon`을 켜.";
}

function report(element, text) {
  if (text) problems.set(element, text);
  else problems.delete(element);
  const banner = document.getElementById("connection");
  const message = [...problems.values()][0] ?? "";
  if ((banner.dataset.message ?? "") !== message) {
    banner.dataset.message = message;
    banner.replaceChildren(
      ...bound(message)
        .split("`")
        .map((part, index) =>
          index % 2
            ? Object.assign(document.createElement("code"), { className: "cmd", textContent: part })
            : part,
        ),
    );
  }
  banner.hidden = !message;
}

let sentText = null;

document.addEventListener("htmx:beforeRequest", (event) => {
  const element = event.detail.elt;
  if (element.hasAttribute("data-poll") && document.hidden) event.preventDefault();
  if (element.id === "composer") {
    sentText = element.elements.prompt.value;
    document.getElementById("send-result").textContent = "보내는 중…";
    // Not `disabled`: that would drop the focus. htmx drops a second submit by itself.
    element.querySelector("button").setAttribute("aria-disabled", "true");
  }
});

document.addEventListener("htmx:sendError", ({ detail }) => {
  report(detail.elt, UNREACHABLE);
  if (detail.elt.id === "composer") {
    complain("연결이 끊겼어. 다시_눌러도 두_번_보내지_않아.");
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
  if (detail.elt.id === "composer") {
    detail.elt.querySelector("button").removeAttribute("aria-disabled");
  }
  if (!detail.xhr.status) return;
  const status = detail.xhr.status;
  // Any answer proves the server is there again, whoever failed to reach it.
  for (const [element, text] of problems) {
    if (text === UNREACHABLE) problems.delete(element);
  }
  // The latest answer for the log decides: what was read, or a notice saying it was not.
  const answered = detail.elt.id === "live" && status === 200;
  const read = answered && !detail.xhr.getResponseHeader("nunchi-unread");
  if (answered) haveRead = read;
  let problem = "";
  if (status === 401 || status === 403 || status === 404) {
    problem = "다시_로그인해야 해. `nunchi web`이 알려_준 새 주소를 열어.";
  } else if (status === 503) {
    problem = daemonOff();
  } else if (status === 504) {
    problem = "데몬이 답하지 않아. `nunchi daemon`을 다시_켜.";
  } else if (status >= 400) {
    problem = "요청을 처리하지 못했어 (" + status + ").";
  }
  report(detail.elt, problem);
  if (read) reopen();
  else if (answered) explain();
  if (problem && detail.elt.id === "composer") {
    // Unanswered is not refused: the daemon may still take the task.
    complain(status === 504 ? "보냈는지 확인하지 못했어. 작업 목록을 먼저 확인해." : "못_보냈어.");
  }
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
