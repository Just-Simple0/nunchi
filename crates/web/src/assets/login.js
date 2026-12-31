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
  if (code) {
    const response = await fetch("/login", { method: "POST", body: code });
    if (response.ok) {
      const base = await response.text();
      localStorage.setItem(STORED, base);
      location.replace(base + "/chat");
      return;
    }
  }

  // The automatically opened tab may already have used this address.
  const base = localStorage.getItem(STORED);
  if (base && /^\/s\/[0-9a-f]{64}$/.test(base)) {
    const response = await fetch(base + "/part/agents");
    // 503 and 504 mean logged in while the daemon is off or not answering.
    if (response.ok || [503, 504].includes(response.status)) {
      location.replace(base + "/chat");
      return;
    }
  }
  if (code) say("spent");
}

function start() {
  const code = location.hash.slice(1);
  // The code must not stay in the address bar or the browser history.
  history.replaceState(null, "", location.pathname);
  logIn(code).catch(() => say("unreachable"));
}

addEventListener("hashchange", start);
start();
