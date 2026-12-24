"use strict";

const status = document.getElementById("login-status");
// Only this origin, port included, can read it back.
const STORED = "nunchi-base";

async function logIn(code) {
  const response = await fetch("/login", { method: "POST", body: code });
  if (!response.ok) {
    status.textContent =
      response.status === 429
        ? "틀린 시도가 너무 많았어. nunchi web을 껐다가 다시 켜."
        : "이 주소는 이미 썼거나 만료됐어. nunchi web을 다시 켜면 새 주소가 나와.";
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
  task?.catch(() => {
    status.textContent = "대시보드 서버에 연결할 수 없어.";
  });
}

addEventListener("hashchange", start);
start();
