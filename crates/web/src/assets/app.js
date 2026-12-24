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

/** What the reader is looking at, so the next swap can put it back. */
function reading(region) {
  if (atBottom()) return { bottom: true };
  const first = [...region.querySelectorAll("li[id]")].find(
    (item) => item.getBoundingClientRect().bottom > 0,
  );
  return first ? { id: first.id, top: first.getBoundingClientRect().top } : null;
}

document.addEventListener("htmx:beforeSwap", ({ detail }) => {
  const target = detail.target;
  if (!detail.requestConfig.elt.hasAttribute("data-poll") || !detail.shouldSwap) return;
  // An open select must not be rebuilt under the pointer.
  const busy = target.tagName === "SELECT" && document.activeElement === target;
  if (busy || shown.get(target) === detail.serverResponse) {
    detail.shouldSwap = false;
    return;
  }
  shown.set(target, detail.serverResponse);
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

function report(element, text) {
  if (text) problems.set(element, text);
  else problems.delete(element);
  const banner = document.getElementById("connection");
  const message = [...problems.values()][0] ?? "";
  if (banner.textContent !== message) banner.textContent = message;
  banner.hidden = !message;
}

let sentText = null;

document.addEventListener("htmx:beforeRequest", (event) => {
  const element = event.detail.elt;
  if (element.hasAttribute("data-poll") && document.hidden) event.preventDefault();
  if (element.id === "composer") {
    sentText = element.elements.prompt.value;
    document.getElementById("send-result").textContent = "보내는 중…";
  }
});

document.addEventListener("htmx:sendError", ({ detail }) => {
  report(detail.elt, "대시보드 서버에 연결할 수 없어. nunchi web이 켜져 있는지 확인해.");
  if (detail.elt.id === "composer") {
    document.getElementById("send-result").textContent =
      "연결이 끊겼어. 다시 눌러도 두 번 보내지 않아.";
  }
});

document.addEventListener("htmx:afterRequest", ({ detail }) => {
  if (!detail.xhr.status) return;
  const status = detail.xhr.status;
  let problem = "";
  if (status === 401 || status === 403 || status === 404) {
    problem = "다시 로그인해야 해. nunchi web이 알려 준 새 주소를 열어.";
  } else if (status === 503) {
    problem = "데몬이 꺼져 있어. 보이는 내용은 마지막으로 받은 거야. 켜지면 이어서 보여 줄게.";
  } else if (status >= 400) {
    problem = "요청을 처리하지 못했어 (" + status + ").";
  }
  report(detail.elt, problem);
  if (problem && detail.elt.id === "composer") {
    document.getElementById("send-result").textContent = "못 보냈어.";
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
    event.target.form.requestSubmit();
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
