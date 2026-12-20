"use strict";

const accessPanel = document.querySelector("#session-access");
const board = document.querySelector("#session-board");
const accessStatus = document.querySelector("#access-status");
const joinForm = document.querySelector("#join-form");
const joinCode = document.querySelector("#join-code");
const joinSession = document.querySelector("#join-session");
const createSession = document.querySelector("#create-session");
const leaveSession = document.querySelector("#leave-session");
const sessionTitle = document.querySelector("#session-title");
const sessionStatus = document.querySelector("#session-status");
const invite = document.querySelector("#invite");
const inviteCode = document.querySelector("#invite-code");
const inviteExpiry = document.querySelector("#invite-expiry");
const copyInvite = document.querySelector("#copy-invite");
const renewInvite = document.querySelector("#renew-invite");

const composer = document.querySelector("#composer");
const textInput = document.querySelector("#clip-text");
const fileInput = document.querySelector("#clip-file");
const selectedFile = document.querySelector("#selected-file");
const clearFile = document.querySelector("#clear-file");
const share = document.querySelector("#share");
const composerStatus = document.querySelector("#composer-status");
const feedStatus = document.querySelector("#feed-status");
const connection = document.querySelector("#connection");
const empty = document.querySelector("#empty");
const list = document.querySelector("#clips");

const ownerKey = "netclip.owner";
const sessionKey = "netclip.session";
const maxFileBytes = 25 * 1024 * 1024;
const maxTextBytes = 64 * 1024;
const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const times = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });

let deviceKey;
let savedSession;
try {
  deviceKey = localStorage.getItem(ownerKey);
  if (!/^[0-9a-f]{64}$/.test(deviceKey ?? "")) {
    deviceKey = Array.from(crypto.getRandomValues(new Uint8Array(32)), (byte) =>
      byte.toString(16).padStart(2, "0")
    ).join("");
    localStorage.setItem(ownerKey, deviceKey);
  }
  savedSession = localStorage.getItem(sessionKey);
} catch {
  deviceKey = null;
}

let session = null;
let sessionBusy = false;
let file = null;
let sharing = false;
let requestNumber = 0;
let lastRendered = 0;
let snapshot = "";

function message(element, value = "", isError = false) {
  element.textContent = value;
  element.hidden = !value;
  element.classList.toggle("error", isError);
}

function sizeLabel(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function selectFile(nextFile) {
  file = nextFile;
  selectedFile.hidden = !file;
  clearFile.hidden = !file;
  textInput.hidden = Boolean(file);
  if (!file) fileInput.value = "";
  selectedFile.textContent = file ? `${file.name} · ${sizeLabel(file.size)}` : "";
  message(composerStatus);
}

async function api(path, options = {}, sessionId = session?.session_id) {
  const headers = new Headers(options.headers);
  if (deviceKey) headers.set("X-Netclip-Owner", deviceKey);
  if (sessionId) headers.set("X-Netclip-Session", sessionId);
  const response = await fetch(path, { ...options, headers });
  if (!response.ok) {
    const error = new Error(
      response.status === 413 ? "This request exceeds the size limit."
        : await response.text() || "Netclip could not complete the request."
    );
    error.status = response.status;
    throw error;
  }
  return response;
}

function setSessionBusy(busy) {
  sessionBusy = busy;
  createSession.disabled = !deviceKey || busy;
  joinSession.disabled = !deviceKey || busy;
  renewInvite.disabled = busy;
  leaveSession.disabled = busy || sharing;
}

function resetBoard() {
  lastRendered = ++requestNumber;
  snapshot = "";
  list.replaceChildren();
  empty.hidden = false;
  empty.textContent = "Loading clips…";
  connection.textContent = "";
  textInput.value = "";
  selectFile(null);
  message(feedStatus);
  message(sessionStatus);
}

function renderInvite() {
  const active = Boolean(session.code && session.code_expires_at * 1000 > Date.now());
  invite.hidden = !active;
  inviteExpiry.hidden = !session.is_owner;
  renewInvite.hidden = !session.is_owner || active;
  inviteCode.textContent = active ? session.code : "";
  if (session.is_owner) {
    inviteExpiry.textContent = active
      ? `Invite expires at ${times.format(session.code_expires_at * 1000)}.`
      : "Invite expired.";
  }
}

function openBoard(info) {
  if (session?.session_id !== info.session_id) resetBoard();
  session = info;
  try {
    localStorage.setItem(sessionKey, session.session_id);
  } catch {
    // The current tab can still use this session.
  }
  accessPanel.hidden = true;
  board.hidden = false;
  sessionTitle.textContent = session.is_owner ? "Your session" : "Joined session";
  joinCode.value = "";
  message(accessStatus);
  renderInvite();
  refresh();
}

function closeBoard(error = "", sessionId = session?.session_id) {
  try {
    if (localStorage.getItem(sessionKey) === sessionId) localStorage.removeItem(sessionKey);
  } catch {
    // The current tab can still leave the session.
  }
  session = null;
  resetBoard();
  board.hidden = true;
  accessPanel.hidden = false;
  message(accessStatus, error, Boolean(error));
}

async function openSession(path, options, restoredId) {
  if (!deviceKey || sessionBusy) return;
  const status = session ? sessionStatus : accessStatus;
  setSessionBusy(true);
  message(status);
  try {
    const response = await api(path, { ...options, signal: AbortSignal.timeout(5000) }, restoredId);
    openBoard(await response.json());
  } catch (error) {
    if (restoredId && error.status === 401) {
      closeBoard("Create or join a session to continue.", restoredId);
    } else {
      message(status, error.message, true);
    }
  } finally {
    setSessionBusy(false);
  }
}

async function copyClip(content, button, status = feedStatus) {
  try {
    if (!navigator.clipboard?.writeText) throw new Error("Clipboard API unavailable");
    await navigator.clipboard.writeText(content.textContent);
  } catch {
    const selection = window.getSelection();
    if (!selection) {
      message(status, "Select the text and copy it manually.", true);
      return;
    }
    const range = document.createRange();
    range.selectNodeContents(content);
    selection.removeAllRanges();
    selection.addRange(range);
    if (!document.execCommand("copy")) {
      message(status, "Text selected. Use your browser’s Copy command.", true);
      return;
    }
    selection.removeAllRanges();
  }
  button.textContent = "Copied";
  message(status);
  setTimeout(() => { button.textContent = button === copyInvite ? "Copy code" : "Copy"; }, 1500);
}

async function downloadClip(clip, button) {
  const sessionId = session?.session_id;
  button.disabled = true;
  try {
    const response = await api(`/api/clips/${clip.id}/download`, {}, sessionId);
    const blob = await response.blob();
    if (sessionId !== session?.session_id) return;
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = clip.filename;
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    message(feedStatus);
  } catch (error) {
    if (sessionId === session?.session_id) message(feedStatus, error.message, true);
  } finally {
    button.disabled = false;
  }
}

async function removeClip(clip, button) {
  button.disabled = true;
  try {
    await api(`/api/clips/${clip.id}`, { method: "DELETE" });
    message(feedStatus, "Clip removed.");
    await refresh();
  } catch (error) {
    message(feedStatus, error.message, true);
    button.disabled = false;
  }
}

function renderClip(clip) {
  const item = document.createElement("li");
  item.className = "clip";
  item.dataset.id = clip.id;

  const content = document.createElement(clip.filename === null ? "pre" : "p");
  content.className = "clip-content";
  content.textContent = clip.filename ?? clip.text;

  const details = document.createElement("div");
  details.className = "clip-details";
  const time = document.createElement("time");
  time.dateTime = clip.created_at;
  time.textContent = dates.format(new Date(clip.created_at));
  details.append(time);
  if (clip.filename !== null) {
    details.append(document.createTextNode(` · ${sizeLabel(clip.size)}`));
  }

  const actions = document.createElement("div");
  actions.className = "clip-actions";
  if (clip.filename !== null) {
    const download = document.createElement("button");
    download.className = "secondary";
    download.textContent = "Download";
    download.addEventListener("click", () => downloadClip(clip, download));
    actions.append(download);
  } else {
    const copy = document.createElement("button");
    copy.className = "secondary";
    copy.textContent = "Copy";
    copy.addEventListener("click", () => copyClip(content, copy));
    actions.append(copy);
  }

  if (clip.can_remove) {
    const remove = document.createElement("button");
    remove.className = "plain remove";
    remove.textContent = "Remove";
    remove.addEventListener("click", () => removeClip(clip, remove));
    actions.append(remove);
  }

  item.append(content, details, actions);
  return item;
}

function renderFeed(clips) {
  const existing = new Map(Array.from(list.children, (item) => [item.dataset.id, item]));
  let position = list.firstElementChild;
  for (const clip of clips) {
    const key = String(clip.id);
    const item = existing.get(key) ?? renderClip(clip);
    existing.delete(key);
    if (item !== position) list.insertBefore(item, position);
    position = item.nextElementSibling;
  }
  for (const stale of existing.values()) stale.remove();
  empty.hidden = clips.length > 0;
  empty.textContent = "No clips yet.";
}

async function refresh() {
  if (!session) return;
  const sessionId = session.session_id;
  renderInvite();
  const request = ++requestNumber;
  try {
    const response = await api("/api/clips", { signal: AbortSignal.timeout(5000) }, sessionId);
    const payload = await response.text();
    if (request < lastRendered || sessionId !== session?.session_id) return;
    lastRendered = request;
    connection.textContent = "";
    if (payload !== snapshot) {
      renderFeed(JSON.parse(payload));
      snapshot = payload;
    }
  } catch (error) {
    if (request < lastRendered || sessionId !== session?.session_id) return;
    if (error.status === 401) {
      closeBoard("Create or join a session to continue.");
      return;
    }
    connection.textContent = "Can’t reach Netclip";
    if (!snapshot) empty.textContent = "Waiting for the board…";
  }
}

fileInput.addEventListener("change", () => selectFile(fileInput.files[0] ?? null));
clearFile.addEventListener("click", () => {
  selectFile(null);
  textInput.focus();
});
textInput.addEventListener("paste", (event) => {
  const pastedFile = event.clipboardData?.files[0];
  if (pastedFile) {
    event.preventDefault();
    selectFile(pastedFile);
  }
});

composer.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (!session || sessionBusy || sharing) return;
  const text = textInput.value;
  if ((!file && new TextEncoder().encode(text).length > maxTextBytes) || file?.size > maxFileBytes) {
    message(composerStatus, file ? "Files can be up to 25 MiB." : "Text can be up to 64 KiB.", true);
    return;
  }
  if (!file && !text.trim()) {
    message(composerStatus, "Paste text or choose a file.", true);
    return;
  }

  sharing = true;
  share.disabled = true;
  clearFile.disabled = true;
  fileInput.disabled = true;
  leaveSession.disabled = true;
  textInput.readOnly = true;
  message(composerStatus, file ? "Uploading…" : "Sharing…");
  try {
    if (file) {
      await api("/api/clips/file", {
        method: "POST",
        headers: { "X-Netclip-Filename": encodeURIComponent(file.name) },
        body: file,
      });
      selectFile(null);
    } else {
      await api("/api/clips/text", { method: "POST", body: text });
      textInput.value = "";
    }
    message(composerStatus, "Shared.");
    await refresh();
  } catch (error) {
    message(composerStatus, error.message, true);
  } finally {
    sharing = false;
    share.disabled = false;
    clearFile.disabled = false;
    fileInput.disabled = false;
    textInput.readOnly = false;
    leaveSession.disabled = sessionBusy;
  }
});

createSession.addEventListener("click", () => openSession("/api/session", { method: "POST" }));
renewInvite.addEventListener("click", () => openSession("/api/session", { method: "POST" }));
joinForm.addEventListener("submit", (event) => {
  event.preventDefault();
  openSession("/api/session/join", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code: joinCode.value }),
  });
});
leaveSession.addEventListener("click", async () => {
  if (!session || sessionBusy || sharing) return;
  setSessionBusy(true);
  try {
    await api("/api/session", { method: "DELETE", signal: AbortSignal.timeout(5000) });
    closeBoard();
  } catch (error) {
    if (error.status === 401) closeBoard();
    else message(sessionStatus, error.message, true);
  } finally {
    setSessionBusy(false);
  }
});
copyInvite.addEventListener("click", () => copyClip(inviteCode, copyInvite, sessionStatus));

setSessionBusy(false);
if (!deviceKey) {
  message(accessStatus, "Allow browser storage to create a device ID and join a session.", true);
} else if (/^[0-9a-f]{32}$/.test(savedSession ?? "")) {
  openSession("/api/session", {}, savedSession);
}

setInterval(() => {
  if (!document.hidden) refresh();
}, 3000);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refresh();
});
