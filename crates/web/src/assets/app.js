// Keeps polled regions from disturbing what the reader is doing. htmx does the requests.
"use strict";

const korean = document.documentElement.lang === "ko";
const t = (ko, en) => korean ? ko : en;
const locale = t("ko-KR", "en-US");
const clock = new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" });
const dated = new Intl.DateTimeFormat(locale, {
  month: "numeric",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
});

function elapsed(ms) {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return t("방금", "Just now");
  if (minutes < 60) return t(`${minutes}분 전`, `${minutes} min ago`);
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return t(`${hours}시간 전`, `${hours} hr ago`);
  const days = Math.floor(hours / 24);
  return t(`${days}일 전`, days === 1 ? "1 day ago" : `${days} days ago`);
}

function writeElapsed() {
  const now = Date.now();
  for (const element of document.querySelectorAll("time[data-elapsed]")) {
    const ms = Number(element.dataset.elapsed);
    const written = elapsed(now - ms);
    if (element.textContent === written) continue;
    element.dateTime = new Date(ms).toISOString();
    element.textContent = written;
  }
}

function writeTimes(root) {
  writeElapsed();
  const today = new Date().toDateString();
  for (const element of root.querySelectorAll("time[data-ms]")) {
    const at = new Date(Number(element.dataset.ms));
    const written = (at.toDateString() === today ? clock : dated).format(at);
    // Only what changed is written, so a selection elsewhere is left alone.
    if (element.textContent === written) continue;
    element.dateTime = at.toISOString();
    element.textContent = written;
  }
}

const atBottom = () =>
  innerHeight + scrollY >= document.documentElement.scrollHeight - 48;
const toBottom = () => scrollTo(0, document.documentElement.scrollHeight);

// The last response swapped into each region: an identical one is not swapped again, so
// focus and text selection stay where they are.
const shown = new WeakMap();
let keep = null;
// How far a list inside a region was scrolled; the swap makes a new list.
let scrolled = null;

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
  const busy = target.tagName === "SELECT" && document.activeElement === target &&
    (target.value || target.hasAttribute("data-unpicked"));
  const next = normal(detail.serverResponse);
  if (busy || shown.get(target) === next) {
    detail.shouldSwap = false;
    return;
  }
  shown.set(target, next);
  const list = target.querySelector("[data-keep-scroll]");
  scrolled = list && [list.scrollLeft, list.scrollTop];
  if (target.tagName === "SELECT") keep = { value: target.value };
  else if (target.hasAttribute("data-stick")) keep = reading(target);
});

document.addEventListener("htmx:afterSwap", ({ detail }) => {
  const target = detail.target;
  writeTimes(document);
  const list = scrolled && target.querySelector("[data-keep-scroll]");
  if (list) [list.scrollLeft, list.scrollTop] = scrolled;
  scrolled = null;
  if (target.id === "send-result" && target.querySelector("[data-question]")) {
    // Its second starts once it has been painted. A hidden tab paints nothing until it is
    // looked at, and a frozen one until it moves again.
    askedAt = Infinity;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (target.querySelector("[data-question]")) askedAt = performance.now();
    }));
    withdraw();
  }
  if (target.id === "agent") {
    const agents = [...target.options].map((option) => option.value).filter(Boolean);
    if (agents.includes(keep?.value)) {
      target.value = keep.value;
    } else if (keep?.value || target.hasAttribute("data-unpicked")) {
      unpick(target, target.dataset.unpicked ?? "gone");
    } else if (agents.length > 1 && document.getElementById("prompt").value) {
      // There was nobody to choose while this was written.
      unpick(target, "late");
    }
    gate(target);
  } else if (target.hasAttribute("data-stick") && keep) {
    if (keep.bottom) toBottom();
    else {
      const item = document.getElementById(keep.id);
      if (item) scrollBy(0, item.getBoundingClientRect().top - keep.top);
    }
  }
  keep = null;
});

const anyAgent = (picker) => [...picker.options].some((option) => option.value);

/** Asks for the picker's options. Only this script sends the event, so they never change
 *  without the rules here. Without htmx nothing is refreshed. */
function refreshPicker() {
  const picker = document.getElementById("agent");
  if (picker && !document.hidden && typeof htmx !== "undefined") htmx.trigger(picker, "nunchi-agents");
}

/** Leaves no agent chosen until the reader picks one, so none is ever chosen for them. */
function unpick(picker, why) {
  picker.dataset.unpicked = why;
  if (anyAgent(picker) && !picker.querySelector("[data-placeholder]")) {
    const option = document.createElement("option");
    option.value = "";
    option.disabled = true;
    option.dataset.placeholder = "";
    option.textContent = t("비서를 골라", "Choose an assistant");
    picker.prepend(option);
    // The picker is `required`, so the browser does not submit the form like this either.
    picker.value = "";
  }
  withdraw();
}

/** Keeps the send button shut while no agent is chosen, and says why. */
function gate(picker) {
  const button = picker.form.querySelector("button");
  if (button.hasAttribute("data-offline")) return;
  const why = anyAgent(picker) ? picker.dataset.unpicked : "none";
  button.disabled = Boolean(why);
  const said = {
    none: t("맡길 비서가 없어. 데몬 설정을 확인해.", "No assistants available. Check the daemon settings."),
    gone: t("고른 비서가 목록에서 빠졌어. 받을 비서를 다시_골라.", "The assistant you chose is no longer available here. Choose one again."),
    late: t("비서 목록이 이제 나왔어. 받을 비서를_골라.", "Assistants are available now. Choose one."),
    restored: t("적던 글을 되살렸어. 받을 비서를 다시_골라.", "Your draft was restored. Choose an assistant again."),
  }[why] ?? "";
  const note = document.getElementById("agent-note");
  // The same words are not written again, so they are read out once.
  if (note.textContent !== bound(said)) note.textContent = bound(said);
}

document.addEventListener("change", ({ target }) => {
  if (target.id !== "agent") return;
  delete target.dataset.unpicked;
  target.querySelector("[data-placeholder]")?.remove();
  withdraw();
  gate(target);
});

// A reload can bring the text back without the agent it was written for. A page that comes
// back whole still has both.
addEventListener("pageshow", ({ persisted }) => {
  const picker = document.getElementById("agent");
  if (persisted || !picker || !document.getElementById("prompt").value) return;
  unpick(picker, "restored");
  gate(picker);
});

// In the messages below "_" joins words that must stay on one line, and backticks mark a
// command.
const bound = (text) => korean ? text.replaceAll("_", "\u00a0") : text;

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
  if (!reachable) return t(
    "대시보드 서버에 연결할 수 없어. `nunchi web`이 켜져_있는지 확인해.",
    "Cannot connect to the dashboard server. Check that `nunchi web` is running.",
  );
  if ([401, 403, 404].includes(status)) {
    return t("다시_로그인해야 해. `nunchi web`이 알려_준 새 주소를 열어.",
      "Sign in again. Open the new address printed by `nunchi web`.");
  }
  if (status >= 400 && daemon === "ok") return t(`요청을 처리하지 못했어 (${status}).`, `Request failed (${status}).`);
  if (said || daemon === "ok") return "";
  const last = region ? t(" 보이는 내용은 마지막으로 받은_거야.", " Showing the last data received.") : "";
  return daemon === "off"
    ? t("데몬이 꺼져 있어." + last + " 터미널에서 `nunchi daemon`을_켜.",
        "The daemon is off." + last + " Run `nunchi daemon` in a terminal.")
    : t("데몬이 답하지 않아." + last + " 다시_켜면 진행 중인 일이 끊길_수_있어.",
        "The daemon isn't responding." + last + " Restarting the daemon may interrupt tasks in progress.");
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

let sentText = null;
// The agent and the form id of the latest press.
let sentTo;
let sentForm = null;
// When the question beside the button was painted; Infinity until then.
let askedAt = -Infinity;
// When the press now on its way was made, which a busy page only handles later.
let pressedAt = null;

const onButton = (event) => Boolean(event.target.closest?.("#composer button"));
document.addEventListener("pointerdown", (event) => {
  if (onButton(event)) pressedAt = event.timeStamp;
}, true);
// A click nothing above announced, as assistive technology makes them.
document.addEventListener("click", (event) => {
  if (onButton(event)) pressedAt ??= event.timeStamp;
}, true);
// A press the browser itself turned down sends nothing.
document.addEventListener("invalid", () => (pressedAt = null), true);

document.addEventListener("htmx:beforeRequest", (event) => {
  const { elt: element, xhr } = event.detail;
  xhr.sent = ++requests;
  // Neither a poll nor an acknowledgement goes out while nobody is looking.
  if (element.matches("[data-poll], [data-ack]") && document.hidden) event.preventDefault();
  if (element.id === "composer") {
    const picker = document.getElementById("agent");
    if (picker?.hasAttribute("data-unpicked")) {
      pressedAt = null;
      event.preventDefault();
      return;
    }
    // The server holds this rule too; a question that arrived unseen only the page knows of.
    // Clicking on starts the second over.
    const pressed =
      pressedAt ?? event.detail.requestConfig.triggeringEvent?.timeStamp ?? performance.now();
    pressedAt = null;
    if (pressed - askedAt < 1000) {
      if (askedAt !== Infinity) askedAt = Math.max(askedAt, pressed);
      tooSoon();
      event.preventDefault();
      return;
    }
    sentText = element.elements.prompt.value;
    sentTo = picker?.value;
    sentForm = document.getElementById("form-id").value;
    document.getElementById("send-result").textContent = t("보내는 중…", "Sending…");
    // Not `disabled`: that would drop the focus. htmx drops a second submit by itself.
    element.querySelector("button").setAttribute("aria-disabled", "true");
  }
});

document.addEventListener("htmx:sendError", ({ detail }) => {
  if (detail.elt.id === "composer") {
    complain(t("연결이 끊겼어. 다시_눌러도 두_번_보내지_않아.", "Connection lost. Pressing Send again won't send the task twice."));
  } else if (detail.elt.hasAttribute("data-poll")) {
    heard(detail.xhr, { reachable: false, status: 0, daemon: "ok" });
  }
});

function line(message, className) {
  return Object.assign(document.createElement("span"), { className, textContent: bound(message) });
}

/** Says beside the button that something went wrong, as the server's own answers do. */
function complain(message, className = "error-text") {
  document.getElementById("send-result").replaceChildren(line(message, className));
}

/** Takes back the question once its agent is not the chosen one. The id that would confirm it
 *  goes with it, so choosing that agent again asks again. */
function withdraw() {
  const question = document.querySelector("#send-result [data-question]");
  if (!question || document.getElementById("agent")?.value === sentTo) return;
  document.getElementById("form-id").value = sentForm;
  askedAt = -Infinity;
  // The question was asked because an earlier press may have sent this text.
  complain(t("이번에는 안_보냈어. 전에 맡겼을 수_있으니 작업_목록을 확인해.",
    "Not sent this time. It may have been sent before, so check the task list."), "warn-text");
}

/** Says under the question that the press was ignored, anew each time. */
function tooSoon() {
  const result = document.getElementById("send-result");
  result.querySelector("[data-hasty]")?.remove();
  const text = line(t("너무 빨랐어. 잠깐_뒤에 눌러.", "Too soon. Wait a moment and try again."), "warn-text");
  text.dataset.hasty = "";
  result.append(text);
}

/** A send with no answer: whether it went is for the task list to say. */
function unanswered(composer) {
  const text = line(t("보냈는지 확인하지_못했어. ", "Could not confirm whether the task was sent. "), "error-text");
  const list = Object.assign(document.createElement("a"), {
    href: composer.getAttribute("action").replace(/send$/, "tasks"),
    textContent: bound(t("작업_목록", "task list")),
  });
  if (korean) text.append(list, bound("을 먼저 확인해."));
  else text.append("Check the ", list, " first.");
  document.getElementById("send-result").replaceChildren(text);
}

/** Points from a closed composer to the notice that says why it stays closed. */
function explain() {
  if (!document.querySelector("#composer button[data-offline]")) return;
  complain(t("지금은 못_보내. 위_안내를_확인해.", "Can't send right now. See the notice above."));
}

/** Opens a composer that was drawn while the daemon could not be read. */
function reopen() {
  const button = document.querySelector("#composer button[data-offline]");
  if (!button) return;
  button.disabled = false;
  button.removeAttribute("data-offline");
  document.getElementById("send-result").textContent = "";
  const picker = document.getElementById("agent");
  if (!picker) return;
  if (picker.hasAttribute("data-unpicked")) gate(picker);
  refreshPicker();
}

document.addEventListener("htmx:afterRequest", ({ detail }) => {
  const { elt: element, xhr } = detail;
  const status = xhr.status;
  if (element.id === "composer") {
    element.querySelector("button").removeAttribute("aria-disabled");
    element.dataset.answered = xhr.sent;
    // Unanswered is not refused: the daemon may still take the task.
    if (status === 504) unanswered(element);
    else if (status && status !== 200) complain(t("못_보냈어.", "Not sent."));
    return;
  }
  // Only the polled regions say how the server and the daemon are.
  if (!status || !element.hasAttribute("data-poll")) return;
  // The latest answer for the log decides: what was read, or a notice saying it was not.
  const answered = element.id === "live" && status === 200;
  const read = answered && !xhr.getResponseHeader("nunchi-unread");
  if (answered) haveRead = read;
  heard(xhr, { reachable: true, status, daemon: daemonState(xhr) });
  if (read) {
    // A later answer may already have said that the daemon is gone again.
    if (!latest.reachable || latest.daemon !== "ok") return;
    reopen();
    recall(xhr.sent);
  } else if (answered) explain();
});

/** Once the daemon answers again, "it is off" turns into what happened to that send. */
function recall(read) {
  const old = document.querySelector("#send-result [data-was-off]");
  if (!old || read < Number(document.getElementById("composer").dataset.answered)) return;
  complain(t("아까 누른_글은 데몬이 꺼져 있어서 못_보냈어. 지금은 다시_누르면 돼.",
    "The previous task was not sent because the daemon was off. You can try again now."), "warn-text");
}

document.addEventListener("sent", () => {
  const prompt = document.getElementById("prompt");
  // Keep whatever was typed while the request was on its way.
  if (prompt.value === sentText) prompt.value = "";
  toBottom();
  htmx.trigger("#live", "refresh");
});

document.addEventListener("keydown", (event) => {
  const shortcut = event.metaKey || event.ctrlKey;
  const onPrompt = event.key === "Enter" && shortcut && event.target.id === "prompt";
  const onControl = (event.key === "Enter" || event.key === " ") && onButton(event);
  if ((onPrompt || onControl) && !event.repeat) pressedAt = event.timeStamp;
  // A held key must not answer the question it has just raised.
  if (event.key === "Enter" && event.repeat && event.target.closest("#composer button")) {
    event.preventDefault();
  }
  if (onPrompt) {
    event.preventDefault();
    if (event.repeat) return;
    const form = event.target.form;
    if (!form.querySelector("button").disabled) form.requestSubmit();
  }
});

document.addEventListener("visibilitychange", () => {
  if (document.hidden) return;
  writeElapsed();
  for (const element of document.querySelectorAll("[data-poll], [data-ack]")) {
    htmx.trigger(element, "refresh");
  }
  refreshPicker();
});

writeTimes(document);
setInterval(refreshPicker, 3_000);
if (document.querySelector("[data-overview]")) {
  setInterval(() => {
    if (!document.hidden) writeElapsed();
  }, 15_000);
}
document.querySelector("[data-keep-scroll] [aria-current]")?.scrollIntoView({ block: "nearest", inline: "nearest" });
if (document.querySelector("[data-stick]")) toBottom();
