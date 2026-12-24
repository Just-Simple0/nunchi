"use strict";

// Shows the one of the page's messages that applies.
function say(which) {
  for (const message of document.querySelectorAll("[data-login]")) {
    message.hidden = message.dataset.login !== which;
  }
}
// Only this origin, port included, can read it back.
const STORED = "nunchi-base";

async function logIn(code) {
  const response = await fetch("/login", { method: "POST", body: code });
  if (!response.ok) {
    say(response.status === 429 ? "limited" : "spent");
    return;
  }
  const base = await response.text();
  localStorage.setItem(STORED, base);
  location.replace(base + "/chat");
}

async function resume(base) {
  const response = await fetch(base + "/part/agents");
  // 503 means logged in while the daemon is off.
  if (response.ok || response.status === 503) location.replace(base + "/chat");
}

function start() {
  const code = location.hash.slice(1);
  // The code must not stay in the address bar or the browser history.
  history.replaceState(null, "", location.pathname);
  const base = localStorage.getItem(STORED);
  const task = code ? logIn(code) : base ? resume(base) : null;
  task?.catch(() => say("unreachable"));
}

addEventListener("hashchange", start);
start();
