// src/elements.ts
function byId(id) {
  const element = document.getElementById(id);
  if (!element) throw new Error(`Thi\u1EBFu ph\u1EA7n t\u1EED #${id}`);
  return element;
}
var els = {
  sidebar: byId("sidebar"),
  overlay: document.getElementById("overlay"),
  sessions: byId("sessions"),
  messages: byId("messages"),
  title: byId("sessionTitle"),
  dir: byId("sessionDir"),
  model: byId("modelSelect"),
  agent: byId("agentSelect"),
  stop: byId("stopBtn"),
  stripState: byId("stripState"),
  dirText: byId("sessionDirText"),
  rename: byId("renameBtn"),
  remove: byId("deleteBtn"),
  prompt: byId("prompt"),
  send: byId("sendBtn"),
  attachBtn: byId("attachBtn"),
  imageInput: byId("imageInput"),
  attachPreview: byId("attachPreview"),
  statusDot: byId("statusDot"),
  statusText: byId("statusText"),
  toast: byId("toast"),
  shellDock: byId("shellDock"),
  newDialog: byId("newDialog"),
  newDir: byId("newDir"),
  newModel: byId("newModel"),
  settingsDialog: byId("settingsDialog"),
  apiBase: byId("apiBase"),
  apiSecret: byId("apiSecret"),
  defaultDir: byId("defaultDir"),
  emptyStatus: byId("emptyStatus"),
  themeBtn: byId("themeBtn"),
  themeLabel: byId("themeLabel"),
  settingsProvider: byId("settingsProvider"),
  settingsModel: byId("settingsModel"),
  keyList: byId("keyList"),
  settingsApproval: byId("settingsApproval"),
  settingsReasoning: byId("settingsReasoning"),
  settingsStream: byId("settingsStream"),
  settingsPath: byId("settingsPath"),
  askDialog: byId("askDialog"),
  askTitle: byId("askTitle"),
  askSession: byId("askSession"),
  askDetail: byId("askDetail"),
  askOptions: byId("askOptions"),
  askInputWrap: byId("askInputWrap"),
  askInput: byId("askInput"),
  askDeny: byId("askDeny"),
  askSend: byId("askSend"),
  modeBadge: byId("modeBadge")
};

// src/state.ts
var state = {
  base: localStorage.getItem("fh.api") || location.origin,
  secret: localStorage.getItem("fh.secret") || "",
  defaultDir: localStorage.getItem("fh.dir") || "",
  theme: localStorage.getItem("fh.theme") === "light" ? "light" : "dark",
  serverDir: "",
  sessions: [],
  current: null,
  messages: [],
  live: "",
  liveReasoning: "",
  models: [],
  agents: ["build", "plan"],
  busy: false,
  stopping: false,
  sse: null,
  sseOk: false,
  connError: "",
  pollTimer: null,
  reloadTimer: null,
  loading: false,
  stickBottom: true,
  reasoning: localStorage.getItem("fh.reasoning") !== "0",
  serverSettings: null,
  serverSettingsOk: false,
  keyDrafts: {},
  keyClears: /* @__PURE__ */ new Set(),
  asks: /* @__PURE__ */ new Map(),
  askActive: null,
  askSending: false,
  askSyncing: false,
  askDone: /* @__PURE__ */ new Set(),
  // Persisted UI state
  currentSessionId: localStorage.getItem("fh.sessionId") || null,
  draftPrompt: localStorage.getItem("fh.draftPrompt") || "",
  pendingImages: [],
  scrollTop: 0,
  openToolIds: new Set(),
  // For tracking if we've done initial restore
  restored: false,
  // Live turn tracking (chi tu du lieu that: delta/tool/ask dang co)
  liveStartedAt: 0,
  liveTimer: null,
  liveReasoningOpen: null,
  shellDockOpen: new Set(),
  shellDockPanelOpen: false
};

function normalizeMessageTime(msg) {
  const t = msg && msg.time && msg.time.created;
  return typeof t === "number" ? t : 0;
}

function mergeLocalMessages(serverMessages) {
  const server = Array.isArray(serverMessages) ? serverMessages.slice() : [];
  const locals = state.messages.filter((m) => m && m.id && String(m.id).startsWith("local_"));
  if (!locals.length) return server;
  const serverUserTexts = new Set(
    server
      .filter((m) => m && m.type === "user")
      .map((m) => String(m.text || "").trim())
      .filter(Boolean)
  );
  for (const local of locals) {
    const text = String(local.text || "").trim();
    const localTime = normalizeMessageTime(local);
    const exists = server.some((m) => {
      if (!m || m.type !== "user") return false;
      const sameText = String(m.text || "").trim() === text;
      if (!sameText) return false;
      const dt = Math.abs(normalizeMessageTime(m) - localTime);
      // cùng nội dung trong cửa sổ 2 phút coi như đã được server ghi nhận
      return localTime === 0 || dt < 120000;
    });
    if (!exists && (!text || !serverUserTexts.has(text))) server.push(local);
  }
  server.sort((a, b) => normalizeMessageTime(a) - normalizeMessageTime(b));
  return server;
}

async function fetchSessionEvents(sessionId) {
  try {
    const payload = await api("/api/chat/sessions/" + encodeURIComponent(sessionId) + "/events?after=0&limit=5000");
    return payload && Array.isArray(payload.data) ? payload.data : [];
  } catch {
    return [];
  }
}

function hydrateLiveFromEvents(events) {
  if (!Array.isArray(events) || !events.length) return { content: "", reasoning: "" };
  let lastTurn = -1;
  for (let i = events.length - 1; i >= 0; i--) {
    const type = events[i] && events[i].type;
    if (type === "turn.done" || type === "turn.aborted") { lastTurn = i; break; }
  }
  let content = "";
  let reasoning = "";
  for (let i = lastTurn + 1; i < events.length; i++) {
    const ev = events[i];
    if (!ev || ev.type !== "assistant.delta") continue;
    const data = ev.data || {};
    const text = typeof data.text === "string" ? data.text : "";
    if (data.kind === "reasoning") reasoning += text;
    else content += text;
  }
  return { content, reasoning };
}

// Persist UI state to localStorage
function persistUIState() {
  try {
    localStorage.setItem("fh.sessionId", state.currentSessionId || "");
    localStorage.setItem("fh.draftPrompt", state.draftPrompt || "");
    localStorage.setItem("fh.scrollTop", String(state.scrollTop || 0));
    localStorage.setItem("fh.stickBottom", state.stickBottom ? "1" : "0");
    localStorage.setItem("fh.openToolIds", JSON.stringify(Array.from(state.openToolIds || [])));
    localStorage.setItem("fh.pendingImages", JSON.stringify(state.pendingImages || []));
    localStorage.setItem("fh.live", state.live || "");
    localStorage.setItem("fh.liveReasoning", state.liveReasoning || "");
  } catch (e) {
    // Ignore localStorage errors (private browsing, quota, etc.)
  }
}

// Restore UI state from localStorage
function restoreUIState() {
  try {
    state.currentSessionId = localStorage.getItem("fh.sessionId") || null;
    state.draftPrompt = localStorage.getItem("fh.draftPrompt") || "";
    state.scrollTop = parseInt(localStorage.getItem("fh.scrollTop") || "0", 10);
    const stick = localStorage.getItem("fh.stickBottom");
    if (stick !== null) state.stickBottom = stick !== "0";
    const openTools = localStorage.getItem("fh.openToolIds");
    if (openTools) {
      state.openToolIds = new Set(JSON.parse(openTools));
    }
    const pendingImages = localStorage.getItem("fh.pendingImages");
    if (pendingImages) {
      state.pendingImages = JSON.parse(pendingImages);
    }
    state.live = localStorage.getItem("fh.live") || "";
    state.liveReasoning = localStorage.getItem("fh.liveReasoning") || "";
  } catch (e) {
    // Ignore localStorage errors
  }
}

// Clear persisted session state (on logout, new session, etc.)
function clearPersistedSessionState() {
  try {
    localStorage.removeItem("fh.sessionId");
    localStorage.removeItem("fh.draftPrompt");
    localStorage.removeItem("fh.scrollTop");
    localStorage.removeItem("fh.stickBottom");
    localStorage.removeItem("fh.openToolIds");
    localStorage.removeItem("fh.pendingImages");
    localStorage.removeItem("fh.live");
    localStorage.removeItem("fh.liveReasoning");
  } catch (e) {
  }
}

// src/dom.ts
var toastTimer;
function toast(message, isError = false) {
  els.toast.textContent = message;
  els.toast.className = "toast show" + (isError ? " err" : "");
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => els.toast.classList.remove("show"), 3200);
}
function escapeHtml(text) {
  return String(text == null ? "" : text).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}
function renderText(text) {
  const raw = String(text == null ? "" : text);
  const pieces = [];
  const fence = /```([^\n`]*)\n([\s\S]*?)```/g;
  let last = 0;
  let match;
  while ((match = fence.exec(raw)) !== null) {
    pieces.push({ type: "text", value: raw.slice(last, match.index) });
    pieces.push({ type: "code", lang: match[1].trim(), value: match[2] });
    last = fence.lastIndex;
  }
  pieces.push({ type: "text", value: raw.slice(last) });
  return pieces.map((part) => {
    if (part.type === "code") {
      return "<pre><code>" + escapeHtml(part.value.replace(/\n$/, "")) + "</code></pre>";
    }
    let html = escapeHtml(part.value);
    html = html.replace(/`([^`\n]+)`/g, "<code>$1</code>");
    html = html.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>");
    return html.replace(/\n/g, "<br>");
  }).join("");
}
function ago(ms) {
  if (!ms) return "";
  const diff = Math.max(0, Date.now() - ms);
  if (diff < 6e4) return "v\u1EEBa xong";
  if (diff < 36e5) return Math.floor(diff / 6e4) + " ph\xFAt";
  if (diff < 864e5) return Math.floor(diff / 36e5) + " gi\u1EDD";
  return Math.floor(diff / 864e5) + " ng\xE0y";
}
function toolLabel(name, input) {
  const n = String(name || "tool").toLowerCase();
  const inp = input && typeof input === "object" ? input : {};
  const rawPath = inp.path || inp.filePath || inp.cwd || "";
  const path = rawPath ? String(rawPath) : "";
  const shortPath = path ? path.split("/").slice(-2).join("/") : "";
  const rawCommand = inp.command ? String(inp.command) : "";
  const cmdShort = rawCommand ? rawCommand.replace(/\s+/g, " ").slice(0, 70) : "";
  const map = {
    read: ["icon-tool-read", "Đọc file", shortPath || path],
    write: ["icon-tool-write", "Ghi file", shortPath || path],
    edit: ["icon-tool-edit", "Sửa file", shortPath || path],
    multiedit: ["icon-tool-edit", "Sửa nhiều chỗ", shortPath || path],
    patch: ["icon-tool-patch", "Áp patch", shortPath || path],
    apply_patch: ["icon-tool-patch", "Áp patch", shortPath || path],
    bash: ["icon-tool-bash", "Chạy lệnh", cmdShort],
    shell: ["icon-tool-bash", "Chạy lệnh", cmdShort],
    exec: ["icon-tool-bash", "Chạy file", shortPath || path],
    run: ["icon-tool-bash", "Chạy lệnh", cmdShort],
    glob: ["icon-tool-glob", "Tìm file", String(inp.pattern || inp.path || "")],
    grep: ["icon-tool-search", "Tìm nội dung", String(inp.pattern || inp.query || "")],
    search: ["icon-tool-search", "Tìm kiếm", String(inp.query || inp.pattern || "")],
    codesearch: ["icon-tool-search", "Tìm code", String(inp.query || inp.pattern || "")],
    websearch: ["icon-tool-web", "Tìm web", String(inp.query || "")],
    webfetch: ["icon-tool-web", "Tải web", String(inp.url || "")],
    fetch: ["icon-tool-web", "Tải URL", String(inp.url || "")],
    ls: ["icon-tool-glob", "Liệt kê", shortPath || path || "."],
    list: ["icon-tool-glob", "Liệt kê", shortPath || path || "."],
    todo: ["icon-tool-todo", "Cập nhật việc", ""],
    todowrite: ["icon-tool-todo", "Cập nhật việc", ""],
    todoread: ["icon-tool-todo", "Xem việc", ""],
    plan: ["icon-tool-plan", "Kế hoạch", String(inp.title || "")],
    question: ["icon-tool-question", "Hỏi người dùng", String(inp.question || "")],
    task: ["icon-tool-task", "Subagent/Task", inp.description ? String(inp.description) : (Array.isArray(inp.tasks) ? inp.tasks.length + " task" : "")],
    skill: ["icon-tool-task", "Skill", String(inp.id || inp.name || "")]
  };
  const meta = map[n] || ["icon-tool-default", String(name || "tool"), shortPath || cmdShort || String(inp.url || inp.query || inp.pattern || "")];
  return { iconName: meta[0], label: meta[1], detail: meta[2] };
}
function toolIcon(name, extraClass) {
  const img = document.createElement("img");
  img.className = "tool-icon" + (extraClass ? " " + extraClass : "");
  img.src = "/web/icons/" + name + ".svg";
  img.alt = "";
  img.loading = "lazy";
  img.decoding = "async";
  return img;
}
function label(text) {
  const div = document.createElement("div");
  div.className = "label";
  div.textContent = text;
  return div;
}
function preBlock(text) {
  const pre = document.createElement("pre");
  pre.textContent = text;
  return pre;
}
function autosize() {
  els.prompt.style.height = "auto";
  els.prompt.style.height = Math.min(180, els.prompt.scrollHeight) + "px";
}

// src/api.ts
function apiUrl(path) {
  return state.base.replace(/\/+$/, "") + path;
}
function authHeader() {
  if (!state.secret) return null;
  const raw = "harness:" + state.secret;
  try {
    return "Basic " + btoa(unescape(encodeURIComponent(raw)));
  } catch {
    return "Basic " + btoa(raw);
  }
}
function backendLabel() {
  try {
    return new URL(state.base).host || state.base;
  } catch {
    return state.base;
  }
}
async function api(path, options = {}) {
  const { body: rawBody, headers: rawHeaders, ...rest } = options;
  const headers = new Headers(rawHeaders);
  let body = rawBody;
  if (rawBody !== void 0 && typeof rawBody !== "string") {
    headers.set("Content-Type", "application/json");
    body = JSON.stringify(rawBody);
  }
  const auth = authHeader();
  if (auth) headers.set("Authorization", auth);
  const opts = {
    ...rest,
    headers,
    body,
    credentials: "same-origin"
  };
  const res = await fetch(apiUrl(path), opts);
  if (res.status === 204) return null;
  const text = await res.text();
  let payload = null;
  try {
    payload = text ? JSON.parse(text) : null;
  } catch {
    payload = text;
  }
  if (!res.ok) {
    const record = payload && typeof payload === "object" ? payload : null;
    const message = record && (record.message || record.error) || typeof payload === "string" && payload.slice(0, 160) || "HTTP " + res.status;
    const err = new Error(String(message));
    err.status = res.status;
    throw err;
  }
  return payload;
}
function consumeUrlToken() {
  try {
    const url = new URL(location.href);
    const token = url.searchParams.get("token") || url.searchParams.get("secret") || "";
    if (token) {
      state.secret = token;
      localStorage.setItem("fh.secret", token);
      url.searchParams.delete("token");
      url.searchParams.delete("secret");
      history.replaceState(
        {},
        url.pathname + (url.search || "") + (url.hash || "")
      );
      toast("\u0110\xE3 nh\u1EADn secret t\u1EEB link");
    }
  } catch {
  }
}

// src/messages.ts
function isNearBottom() {
  return els.messages.scrollHeight - els.messages.scrollTop - els.messages.clientHeight < 120;
}
function scrollToBottom(force = false) {
  if (force || state.stickBottom) {
    requestAnimationFrame(() => {
      els.messages.scrollTop = els.messages.scrollHeight;
    });
  }
}
function ensureLiveNode() {
  let node = document.getElementById("liveRow");
  if (node) return node;
  node = document.createElement("div");
  node.id = "liveRow";
  node.className = "row assistant";
  node.innerHTML = '<div class="assistant"><div class="live-indicator" id="liveIndicator" aria-live="polite"><span class="spinner" id="liveSpinner"></span><span id="liveIndicatorText">Đang trả lời…</span><span class="live-meta" id="liveMeta"></span><button type="button" class="live-stop" id="liveStopBtn" title="Dừng lượt" aria-label="Dừng lượt" hidden>Dừng</button><span class="dots" id="liveDots"><span></span><span></span><span></span></span></div><details class="reasoning live-reasoning" id="liveReasoning" hidden><summary>Suy luận trực tiếp</summary><div class="body" id="liveReasoningBody"></div></details><div class="text" id="liveText"></div></div>';
  els.messages.appendChild(node);
  const stop = node.querySelector("#liveStopBtn");
  if (stop) stop.addEventListener("click", () => { void interrupt(); });
  const rb = node.querySelector("#liveReasoning");
  if (rb) rb.addEventListener("toggle", () => { state.liveReasoningOpen = rb.open; });
  return node;
}
function liveToolStats() {
  let start = 0;
  for (let i = state.messages.length - 1; i >= 0; i--) {
    if (state.messages[i] && state.messages[i].type === "user") { start = i + 1; break; }
  }
  let total = 0;
  let running = 0;
  let last = null;
  for (let i = start; i < state.messages.length; i++) {
    const m = state.messages[i];
    if (!m || m.type !== "assistant") continue;
    const parts = Array.isArray(m.content) ? m.content : [];
    for (const part of parts) {
      if (!part || part.type !== "tool") continue;
      total++;
      if (part.state && part.state.status === "running") running++;
      last = part;
    }
  }
  return { total, running, last };
}
function livePhase() {
  const ask = pendingAsk();
  if (ask) return { key: "waiting", label: ask.kind === "form" ? "Đang chờ bạn trả lời…" : "Đang chờ bạn phê duyệt…" };
  if (state.stopping) return { key: "stopping", label: "Đang dừng lượt…" };
  const tool = runningToolPart();
  if (tool) {
    const meta = toolLabel(tool.name, tool.state && tool.state.input);
    return { key: "tool", label: "Đang " + String(meta.label || "chạy tool").toLowerCase() + "…", tool, meta };
  }
  // Check for tool timeline: list tools from the last assistant message
  const toolTimeline = toolTimelineParts();
  if (toolTimeline && toolTimeline.length > 0) {
    return { key: "toolTimeline", label: toolTimeline.length + " tool" + (toolTimeline.length > 1 ? "s" : "") + " · " + (toolTimeline.filter(t => t.state && t.state.status === "running").length + " đang chạy"), toolTimeline };
  }
  if (state.liveReasoning && !state.live) return { key: "reasoning", label: "Đang suy luận…" };
  if (state.live) return { key: "answer", label: "Đang trả lời…" };
  if (state.busy) return { key: "model", label: "Đang gọi model…" };
  return null;
}
function formatElapsed(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return s + "s";
  return Math.floor(s / 60) + "m" + String(s % 60).padStart(2, "0") + "s";
}
function liveMetaText(phase) {
  const parts = [];
  if (state.liveStartedAt) parts.push(formatElapsed(Date.now() - state.liveStartedAt));
  const stats = liveToolStats();
  if (stats.total > 0) {
    parts.push(stats.total + " tool" + (stats.running ? " · " + stats.running + " đang chạy" : ""));
    if (phase && phase.key === "tool" && phase.meta && phase.meta.detail) parts.push(String(phase.meta.detail).slice(0, 48));
  }
  if (state.live) parts.push(state.live.length + " ký tự");
  if (state.liveReasoning && state.live) parts.push("suy luận " + state.liveReasoning.length + " ký tự");
  return parts.join(" · ");
}
function stopLiveTimer() {
  if (state.liveTimer !== null) { clearInterval(state.liveTimer); state.liveTimer = null; }
}
function startLiveTimer() {
  if (state.liveTimer !== null) return;
  state.liveTimer = window.setInterval(() => {
    const metaEl = document.getElementById("liveMeta");
    const phase = livePhase();
    if (metaEl && phase) {
      const t = liveMetaText(phase);
      if (metaEl.textContent !== t) metaEl.textContent = t;
    }
    refreshStatus();
  }, 1000);
}
function updateLiveNode() {
  const phase = livePhase();
  if (!phase && !state.live && !state.liveReasoning && !state.stopping) {
    const node2 = document.getElementById("liveRow");
    if (node2) node2.remove();
    stopLiveTimer();
    state.liveStartedAt = 0;
    refreshStatus();
    return;
  }
  if (!state.liveStartedAt) state.liveStartedAt = Date.now();
  startLiveTimer();
  const node = ensureLiveNode();
  const reasoningBox = node.querySelector("#liveReasoning");
  const reasoningBody = node.querySelector("#liveReasoningBody");
  const text = node.querySelector("#liveText");
  const indicator = node.querySelector("#liveIndicatorText");
  const metaEl = node.querySelector("#liveMeta");
  const indicatorBox = node.querySelector("#liveIndicator");
  const showReasoning = state.reasoning && !!state.liveReasoning;
  reasoningBox.hidden = !showReasoning;
  if (showReasoning) {
    if (state.liveReasoningOpen === null) reasoningBox.open = !state.live;
    else reasoningBox.open = !!state.liveReasoningOpen;
    if (reasoningBody.textContent !== state.liveReasoning) {
      reasoningBody.textContent = state.liveReasoning;
    }
  }
  if (state.live) {
    text.hidden = false;
    text.innerHTML = renderText(state.live);
  } else if (state.liveReasoning && !state.reasoning) {
    text.hidden = false;
    text.textContent = "(đang suy luận…)";
  } else {
    text.hidden = true;
    text.innerHTML = "";
  }
  if (phase) {
    indicator.textContent = phase.label;
    if (indicatorBox) indicatorBox.dataset.phase = phase.key;
    if (metaEl) metaEl.textContent = liveMetaText(phase);
  }
  // Nút Dừng trong live + spinner/dots: khi đang dừng thì không xoay giả.
  const liveStop = node.querySelector("#liveStopBtn");
  const liveSpinner = node.querySelector("#liveSpinner");
  const liveDots = node.querySelector("#liveDots");
  const showStop = !!(state.busy || state.stopping || runningToolPart());
  if (liveStop) {
    liveStop.hidden = !showStop;
    liveStop.disabled = !!state.stopping;
    liveStop.textContent = state.stopping ? "Đang dừng…" : "Dừng";
  }
  if (liveSpinner) liveSpinner.hidden = !!state.stopping;
  if (liveDots) liveDots.hidden = !!state.stopping;

  // Tool timeline: hiện khi có tool trong lượt hiện tại / busy / stopping.
  const toolTimeline = toolTimelineParts() || [];
  const showTimeline = toolTimeline.length > 0 || state.busy || state.stopping;
  const sig = toolTimeline.map((t) => {
    const st = (t.state && t.state.status) || "running";
    const meta = toolLabel(t.name, t.state && t.state.input);
    return [st, meta.label || t.name || "tool", meta.detail || ""].join("|");
  }).join("||") + `::${state.busy ? 1 : 0}:${state.stopping ? 1 : 0}`;
  let timelineEl = node.querySelector(".tool-timeline");
  if (!showTimeline) {
    if (timelineEl) timelineEl.remove();
  } else {
    if (!timelineEl) {
      timelineEl = document.createElement("div");
      timelineEl.className = "tool-timeline";
      const insertAfter = indicatorBox || node.querySelector("#liveMeta");
      if (insertAfter) insertAfterElement(insertAfter, timelineEl);
      else node.appendChild(timelineEl);
    }
    if (timelineEl.dataset.sig !== sig) {
      timelineEl.dataset.sig = sig;
      timelineEl.innerHTML = "";
      const header = document.createElement("div");
      header.className = "tool-timeline-header";
      const running = toolTimeline.filter((t) => (t.state && t.state.status) === "running").length;
      header.textContent = "Tool timeline" + (toolTimeline.length ? ` · ${toolTimeline.length}` + (running ? ` (${running} đang chạy)` : "") : "");
      timelineEl.appendChild(header);
      if (!toolTimeline.length) {
        const empty = document.createElement("div");
        empty.className = "tool-row muted";
        empty.textContent = state.stopping ? "Đang dừng lượt…" : "Đang chờ tool…";
        timelineEl.appendChild(empty);
      } else {
        for (const t of toolTimeline) {
          let status = (t.state && t.state.status) || "running";
          if (status === "running" && !state.busy) status = "interrupted";
          if (status === "running" && state.stopping) status = "running";
          const meta = toolLabel(t.name, t.state && t.state.input);
          const row = document.createElement("div");
          row.className = "tool-row " + status;
          const icon = status === "running"
            ? (() => { const s = document.createElement("span"); s.className = "spinner"; return s; })()
            : toolIcon(meta.iconName, "tool-status-icon " + status);
          const name = document.createElement("span");
          name.className = "tool-name";
          name.textContent = meta.label || t.name || "tool";
          row.append(icon, name);
          if (meta.detail) {
            const detail = document.createElement("span");
            detail.className = "tool-detail";
            detail.textContent = meta.detail;
            row.appendChild(detail);
          }
          timelineEl.appendChild(row);
        }
      }
    }
  }
  scrollToBottom(false);
  renderShellDock();
  refreshStatus();
}

// Helper: insert element after another element
function insertAfterElement(refNode, newNode) {
  const parent = refNode.parentNode;
  const next = refNode.nextSibling;
  if (next) {
    parent.insertBefore(newNode, next);
  } else {
    parent.appendChild(newNode);
  }
}
function renderMessages(forceScroll = false) {
  const keepBottom = forceScroll || state.stickBottom;
  els.messages.innerHTML = "";
  if (!state.current) {
    els.messages.innerHTML = '<div class="empty"><h2>Ch\xE0o b\u1EA1n \u{1F44B}</h2><div>Ch\u1ECDn m\u1ED9t phi\xEAn ho\u1EB7c t\u1EA1o phi\xEAn m\u1EDBi r\u1ED3i nh\u1EADp y\xEAu c\u1EA7u.</div><div class="pill">' + escapeHtml(
      (() => {
        try {
          return new URL(state.base).host || state.base;
        } catch {
          return state.base;
        }
      })()
    ) + "</div></div>";
    renderShellDock();
    refreshStatus();
    return;
  }
  if (!state.messages.length && !state.live && !state.liveReasoning) {
    const div = document.createElement("div");
    div.className = "empty";
    div.innerHTML = '<h2>B\u1EAFt \u0111\u1EA7u th\xF4i</h2><div>Nh\u1EADp y\xEAu c\u1EA7u b\xEAn d\u01B0\u1EDBi. Agent c\xF3 th\u1EC3 \u0111\u1ECDc/s\u1EEDa file v\xE0 ch\u1EA1y l\u1EC7nh trong th\u01B0 m\u1EE5c phi\xEAn.</div><div class="pill">' + escapeHtml(state.current.location && state.current.location.directory || "") + "</div>";
    els.messages.appendChild(div);
    renderShellDock();
    refreshStatus();
    return;
  }
  for (const message of state.messages) {
    els.messages.appendChild(messageRow(message));
  }
  if (state.live || state.liveReasoning || state.busy) updateLiveNode();
  renderShellDock();
  if (keepBottom) {
    scrollToBottom(true);
  } else if (state.scrollTop > 0) {
    // Restore scroll position
    requestAnimationFrame(() => {
      els.messages.scrollTop = state.scrollTop;
    });
  }
  refreshStatus();
}
function messageRow(message) {
  const row = document.createElement("div");
  row.className = "row " + (message.type === "user" ? "user" : "assistant");
  if (message.type === "user") {
    const bubble = document.createElement("div");
    bubble.className = "bubble";
    if (message.text) {
      const t = document.createElement("div");
      t.textContent = message.text;
      bubble.appendChild(t);
    }
    const imgs = Array.isArray(message.images) ? message.images : [];
    if (imgs.length) {
      const wrap = document.createElement("div");
      wrap.className = "msg-images";
      for (const imgPart of imgs) {
        const url = imgPart && imgPart.image_url && imgPart.image_url.url ? imgPart.image_url.url : (imgPart && imgPart.url);
        if (!url) continue;
        const im = document.createElement("img");
        im.src = url;
        im.className = "msg-img";
        wrap.appendChild(im);
      }
      bubble.appendChild(wrap);
    }
    row.appendChild(bubble);
    return row;
  }
  if (message.type === "idle") {
    const div = document.createElement("div");
    div.className = "idle" + (message.outcome && message.outcome !== "succeeded" ? " bad" : "");
    const map = {
      succeeded: "l\u01B0\u1EE3t xong",
      aborted: "\u0111\xE3 d\u1EEBng",
      failed: "l\u1ED7i",
      verify: "d\u1EEBng ki\u1EC3m ch\u1EE9ng"
    };
    const verified = message.verified === true ? " \xB7 [t\u1EF1 ki\u1EC3m ch\u1EE9ng]" : message.verified === false ? " \xB7 [ch\u01B0a ki\u1EC3m ch\u1EE9ng]" : "";
    div.textContent = (map[message.outcome || ""] || "l\u01B0\u1EE3t xong") + verified + (message.error && message.error.message ? " \xB7 " + message.error.message : "");
    const verify = message.verify;
    const blocks = verify && Array.isArray(verify.blocks) ? verify.blocks : [];
    const warnings = verify && Array.isArray(verify.warnings) ? verify.warnings : [];
    if (!blocks.length && !warnings.length) {
      row.appendChild(div);
      return row;
    }
    const wrap = document.createElement("div");
    wrap.className = "verify-wrap";
    wrap.appendChild(div);
    const details = document.createElement("details");
    details.className = "verify-details";
    const summary = document.createElement("summary");
    summary.textContent = "Ki\u1EC3m ch\u1EE9ng: " + blocks.length + " ch\u1EB7n \xB7 " + warnings.length + " c\u1EA3nh b\xE1o";
    const body = document.createElement("div");
    body.className = "body";
    for (const issue of blocks.concat(warnings)) {
      const line = document.createElement("div");
      const mark = issue.severity === "block" ? "\u26D4 " : "\u26A0\uFE0F ";
      line.textContent = mark + (issue.code ? issue.code + ": " : "") + (issue.message || "");
      if (issue.severity === "block") line.className = "verify-line block";
      body.appendChild(line);
    }
    details.append(summary, body);
    wrap.appendChild(details);
    row.appendChild(wrap);
    return row;
  }
  const box = document.createElement("div");
  box.className = "assistant";
  const parts = Array.isArray(message.content) ? message.content : [];
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    if (part.type === "reasoning" && state.reasoning) {
      const details = document.createElement("details");
      details.className = "reasoning";
      const summary = document.createElement("summary");
      summary.textContent = "Suy lu\u1EADn";
      const body = document.createElement("div");
      body.className = "body";
      body.textContent = part.text || "";
      details.append(summary, body);
      box.appendChild(details);
    } else if (part.type === "text") {
      const div = document.createElement("div");
      div.className = "text";
      div.innerHTML = renderText(part.text || "");
      box.appendChild(div);
    } else if (part.type === "tool") {
      box.appendChild(toolCard(part, i, message.id));
    }
  }
  if (message.model && message.model.id) {
    const foot = document.createElement("div");
    foot.className = "msg-foot";
    foot.textContent = (message.model.providerID || "") + " / " + message.model.id;
    box.appendChild(foot);
  }
  row.appendChild(box);
  return row;
}
function toolCard(part, index, messageId) {
  const card = document.createElement("div");
  let status = part.state && part.state.status || "running";
  // Nếu session không còn busy nhưng log bị thiếu tool.result (crash/mất SSE),
  // không để spinner chạy vô hạn. Khi đang bấm dừng cũng coi tool running là gián đoạn.
  const sessionBusy = !!state.busy;
  if (status === "running" && (!sessionBusy || state.stopping)) status = "interrupted";
  card.className = "tool";
  card.dataset.status = status;
  // Generate a unique ID for this tool card using tool call ID if available,
  // otherwise fall back to session + messageId + index
  const toolCallId = part.id || part.callId || part.toolCallId;
  const toolId = state.current && toolCallId
    ? state.current.id + "_" + toolCallId
    : state.current && messageId
      ? state.current.id + "_" + messageId + "_" + index
      : state.current
        ? state.current.id + "_" + index
        : "tool_" + index;
  card.dataset.toolId = toolId;
  const meta = toolLabel(part.name, part.state && part.state.input);
  const head = document.createElement("div");
  head.className = "tool-head";
  const icon = status === "running" ? document.createElement("span") : toolIcon(meta.iconName, "tool-kind-icon");
  if (status === "running") {
    icon.className = "spinner";
  }
  const name = document.createElement("span");
  name.className = "tool-name";
  name.textContent = meta.label;
  const detail = document.createElement("span");
  detail.className = "tool-meta";
  detail.textContent = meta.detail || "";
  detail.title = meta.detail || "";
  const badge = document.createElement("span");
  badge.className = "badge " + status;
  badge.textContent = status === "completed" ? "xong" : status === "error" ? "l\u1ED7i" : status === "interrupted" ? "đã gián đoạn" : "\u0111ang ch\u1EA1y";
  head.append(icon, name, detail, badge);
  const body = document.createElement("div");
  body.className = "tool-body";
  const input = part.state && part.state.input;
  if (input !== void 0 && input !== null && input !== "") {
    body.appendChild(label("\u0110\u1EA7u v\xE0o"));
    const serialized = typeof input === "string" ? input : JSON.stringify(input, null, 2);
    body.appendChild(preBlock(serialized ?? ""));
  }
  const content = part.state && Array.isArray(part.state.content) ? part.state.content : [];
  const output = content.map((block) => block && block.text != null ? block.text : "").join("");
  if (output) {
    body.appendChild(
      label(status === "running" ? "\u0110ang nh\u1EADn k\u1EBFt qu\u1EA3" : "K\u1EBFt qu\u1EA3")
    );
    body.appendChild(preBlock(output));
  } else if (status === "running") {
    body.appendChild(label("Tr\u1EA1ng th\xE1i"));
    const p = document.createElement("div");
    p.className = "tool-note";
    p.textContent = part.name === "bash" ? "L\u1EC7nh \u0111ang ch\u1EA1y\u2026 b\u1EA1n c\xF3 th\u1EC3 b\u1EA5m D\u1EEBng \u0111\u1EC3 ng\u1EAFt." : "\u0110ang th\u1EF1c hi\u1EC7n\u2026";
    body.appendChild(p);
  } else if (status === "interrupted" && !output) {
    body.appendChild(label("Tr\u1EA1ng th\xE1i"));
    const p = document.createElement("div");
    p.className = "tool-note";
    p.textContent = "Tool không có kết quả cuối (bị dừng/mất kết nối/timeout). Hãy chạy lại nếu cần.";
    body.appendChild(p);
  }
  if (part.state && part.state.error && part.state.error.message) {
    body.appendChild(label("L\u1ED7i"));
    body.appendChild(preBlock(part.state.error.message));
  }
  head.addEventListener("click", () => {
    card.classList.toggle("open");
    if (card.classList.contains("open")) {
      state.openToolIds.add(toolId);
    } else {
      state.openToolIds.delete(toolId);
    }
    persistUIState();
  });
  // Restore open state from persisted state
  if (state.openToolIds.has(toolId)) {
    card.classList.add("open");
  }
  if (status === "error" || status === "interrupted") card.classList.add("open");
  card.append(head, body);
  return card;
}
function applyReasoning(on) {
  state.reasoning = !!on;
  localStorage.setItem("fh.reasoning", state.reasoning ? "1" : "0");
  if (state.current) {
    renderMessages(false);
  } else {
    const row = document.getElementById("liveRow");
    if (row && !state.live && !state.liveReasoning) row.remove();
    else if (row) updateLiveNode();
  }
}

// src/models.ts
function fillModels() {
  els.model.innerHTML = "";
  els.newModel.innerHTML = "";
  if (!state.models.length) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "(ch\u01B0a c\xF3 model)";
    els.model.appendChild(opt);
    els.newModel.appendChild(opt.cloneNode(true));
    return;
  }
  for (const model of state.models) {
    const value = (model.providerID || "") + "\0" + (model.modelID || model.id || "");
    const labelText = (model.providerID ? model.providerID + " / " : "") + (model.modelID || model.id || "");
    const option = document.createElement("option");
    option.value = value;
    option.textContent = labelText;
    els.model.appendChild(option);
    els.newModel.appendChild(option.cloneNode(true));
  }
  if (state.current && state.current.model) {
    setSelectValue(
      els.model,
      state.current.model.providerID,
      state.current.model.id
    );
  }
  if (!els.newModel.value && els.model.value) els.newModel.value = els.model.value;
}
function setSelectValue(select, provider, model) {
  const value = (provider || "") + "\0" + (model || "");
  for (const option of Array.from(select.options)) {
    if (option.value === value) {
      select.value = value;
      return;
    }
  }
}
function currentModel() {
  const value = els.model.value || "";
  const index = value.indexOf("\0");
  if (index < 0) return null;
  return {
    providerID: value.slice(0, index),
    modelID: value.slice(index + 1)
  };
}
async function loadInfo() {
  try {
    const payload = await api("/api/info");
    const data = payload && payload.data;
    if (data && data.workdir) {
      state.serverDir = data.workdir;
      if (!state.defaultDir) {
        state.defaultDir = data.workdir;
        els.defaultDir.value = data.workdir;
        els.newDir.value = data.workdir;
      }
    }
  } catch {
  }
}
async function loadModels() {
  try {
    const payload = await api("/api/model");
    state.models = payload && payload.data || [];
    fillModels();
  } catch (err) {
    if (err.status !== 401) {
      toast("Kh\xF4ng t\u1EA3i \u0111\u01B0\u1EE3c model: " + err.message, true);
    }
  }
}
async function loadAgents() {
  try {
    const payload = await api("/api/agent");
    const rows = payload && payload.data || [];
    if (rows.length) {
      state.agents = rows.map((row) => row.id).filter(Boolean);
      els.agent.innerHTML = "";
      for (const id of state.agents) {
        const option = document.createElement("option");
        option.value = id;
        option.textContent = id;
        els.agent.appendChild(option);
      }
    }
  } catch {
  }
}
async function setModel(model, quiet = false) {
  if (!state.current || !model || !model.providerID) return;
  try {
    await api(
      "/api/session/" + encodeURIComponent(state.current.id) + "/model",
      {
        method: "POST",
        body: {
          model: { providerID: model.providerID, modelID: model.modelID }
        }
      }
    );
    state.current.model = {
      providerID: model.providerID,
      id: model.modelID
    };
    if (!quiet) toast("\u0110\xE3 \u0111\u1ED5i model");
  } catch (err) {
    toast("\u0110\u1ED5i model l\u1ED7i: " + err.message, true);
  }
}
async function setAgent(agent) {
  if (!state.current) return;
  try {
    await api(
      "/api/session/" + encodeURIComponent(state.current.id) + "/agent",
      { method: "POST", body: { agent } }
    );
    state.current.agent = agent;
    toast("\u0110\xE3 \u0111\u1ED5i agent: " + agent);
  } catch (err) {
    toast("\u0110\u1ED5i agent l\u1ED7i: " + err.message, true);
  }
}

// src/status.ts
function pendingAsk() {
  if (state.askActive) return state.askActive;
  const first = state.asks.values().next();
  return first.done ? null : first.value;
}
function runningToolPart() {
  for (let i = state.messages.length - 1; i >= 0; i -= 1) {
    const message = state.messages[i];
    if (!message || message.type !== "assistant") continue;
    const parts = Array.isArray(message.content) ? message.content : [];
    for (let j = parts.length - 1; j >= 0; j -= 1) {
      const part = parts[j];
      if (part && part.type === "tool" && part.state && part.state.status === "running") {
        return part;
      }
    }
  }
  return null;
}
function isShellToolName(name) {
  const n = String(name || "").toLowerCase();
  return n === "bash" || n === "shell" || n === "exec" || n === "run";
}
function shellCommandOf(part) {
  const input = part && part.state && part.state.input;
  if (!input || typeof input !== "object") return "";
  return String(input.command || input.cmd || "").trim();
}
function collectShellGroups() {
  const groups = new Map();
  const list = [];
  for (let mi = 0; mi < state.messages.length; mi++) {
    const message = state.messages[mi];
    if (!message || message.type !== "assistant") continue;
    const parts = Array.isArray(message.content) ? message.content : [];
    for (let pi = 0; pi < parts.length; pi++) {
      const part = parts[pi];
      if (!part || part.type !== "tool" || !isShellToolName(part.name)) continue;
      let status = part.state && part.state.status || "running";
      if (status === "running" && (!state.busy || state.stopping)) status = "interrupted";
      const command = shellCommandOf(part);
      const key = command || ("__shell__" + mi + "_" + pi);
      const existing = groups.get(key);
      const item = { part, message, status, command, index: pi };
      if (existing) {
        existing.items.push(item);
        if (status === "running") existing.running++;
        if (status === "error") existing.error++;
        if (status === "completed") existing.completed++;
        existing.last = item;
      } else {
        const g = {
          key,
          command: command || "(shell)",
          items: [item],
          running: status === "running" ? 1 : 0,
          error: status === "error" ? 1 : 0,
          completed: status === "completed" ? 1 : 0,
          last: item,
        };
        groups.set(key, g);
        list.push(g);
      }
    }
  }
  return list;
}
// Collect all tool parts from the last assistant message (the current turn).
// Returns array of {name, state, input} objects for the timeline.
function toolTimelineParts() {
  for (let i = state.messages.length - 1; i >= 0; i--) {
    const message = state.messages[i];
    if (!message || message.type !== "assistant") continue;
    const parts = Array.isArray(message.content) ? message.content : [];
    const toolParts = [];
    for (const part of parts) {
      if (part && part.type === "tool") {
        toolParts.push({
          name: part.name,
          state: part.state,
          input: part.state && part.state.input,
        });
      }
    }
    if (toolParts.length > 0) return toolParts;
  }
  return null;
}
function statusLabel() {
  const phase = livePhase();
  if (phase) return phase.label.charAt(0).toLowerCase() + phase.label.slice(1);
  if (!state.sseOk && state.connError) return state.connError;
  return state.sseOk ? "tr\u1EF1c tuy\u1EBFn" : "\u0111ang polling";
}
function refreshStatus() {
  const text = statusLabel();
  if (els.statusText) els.statusText.textContent = text;
  const dot = state.busy || state.askActive || state.asks.size > 0 ? "busy" : state.sseOk ? "live" : "off";
  if (els.statusDot) els.statusDot.className = "status-dot " + dot;
  updateStrip();
}
function updateStrip() {
  // Trạng thái gọn nằm ngay trong dòng dir của topbar (không thêm hàng riêng):
  // dir + " · đang chạy/đang dừng" khi bận; tooltip giữ đường dẫn đầy đủ.
  const dirEl = els.dir;
  const dirTextEl = els.dirText;
  const stateEl = els.stripState;
  if (!dirEl || !dirTextEl || !stateEl) return;
  const dir = (state.current && state.current.location && state.current.location.directory) || "";
  const title = (state.current && state.current.title) || "";
  const modelText = (els.model && els.model.value) || (state.current && state.current.model && state.current.model.id) || "";
  const modelLabel = modelText ? modelText.replace(/\0/g, " / ") : "";
  const outcome = (state.current && state.current.outcome) || "";
  const parts = [];
  if (title) parts.push(title);
  if (modelLabel) parts.push(modelLabel);
  if (outcome) parts.push(outcome);
  dirTextEl.textContent = dir || "chưa chọn phiên";
  dirEl.title = parts.length ? parts.join(" · ") + (dir ? " · " + dir : "") : dir || "chưa chọn phiên";
  const label = state.stopping ? "đang dừng" : state.busy ? "đang chạy" : "";
  stateEl.textContent = label ? " · " + label : "";
  stateEl.dataset.state = label ? "busy" : "ready";
  stateEl.hidden = !label;
}
function setBusy(busy) {
  const wasBusy = state.busy;
  state.busy = !!busy;
  if (state.current && state.current.time) state.current.time.busy = state.busy;
  if (!state.busy && wasBusy) {
    // Đã dừng/bận xong: reset trạng thái dừng và render lại để tool running -> interrupted.
    state.stopping = false;
    state.liveStartedAt = 0;
    state.liveReasoningOpen = null;
    stopLiveTimer();
    const liveNode = document.getElementById("liveRow");
    if (liveNode && !state.live && !state.liveReasoning) liveNode.remove();
    renderMessages(false);
  } else if (state.busy || state.stopping) {
    // Cập nhật live row (nút dừng/spinner/timeline) ngay.
    updateLiveNode();
  }
  els.stop.hidden = !state.busy;
  els.stop.disabled = state.stopping;
  els.stop.dataset.state = state.stopping ? "stopping" : "running";
  els.stop.title = state.stopping ? "Đang dừng…" : "Dừng lượt";
  els.stop.setAttribute("aria-label", state.stopping ? "Đang dừng lượt" : "Dừng lượt");
  updateStrip();
  refreshStatus();
  els.emptyStatus.textContent = backendLabel();
}
function setStatusOff(err) {
  state.sseOk = false;
  state.connError = err && err.status === 401 ? "ch\u01B0a \u0111\u0103ng nh\u1EADp / sai secret" : "m\u1EA5t k\u1EBFt n\u1ED1i (\u0111ang th\u1EED l\u1EA1i)";
  refreshStatus();
}
function modeLabel(mode) {
  const map = {
    plan: "plan \xB7 ch\u1EC9 \u0111\u1ECDc",
    suggest: "suggest \xB7 h\u1ECFi khi ghi/ch\u1EA1y/m\u1EA1ng",
    "auto-edit": "auto-edit \xB7 t\u1EF1 ghi file, h\u1ECFi shell/m\u1EA1ng",
    "full-auto": "full-auto \xB7 t\u1EF1 ghi/ch\u1EA1y, h\u1ECFi m\u1EA1ng",
    yolo: "yolo \xB7 kh\xF4ng h\u1ECFi, t\u1EF1 l\xE0m m\u1ECDi th\u1EE9"
  };
  return map[mode] || "";
}
function updateModeBadge(mode) {
  if (!els.modeBadge) return;
  const current = String(mode || state.serverSettings && state.serverSettings.approval || "");
  const label = modeLabel(current);
  els.modeBadge.textContent = label;
  els.modeBadge.hidden = !label;
  els.modeBadge.title = label ? "Ch\u1EBF \u0111\u1ED9 duy\u1EC7t hi\u1EC7n t\u1EA1i: " + label + ". \u0110\u1ECDc file v\xE0 t\xECm file lu\xF4n mi\u1EC5n duy\u1EC7t; yolo kh\xF4ng h\u1ECFi g\xEC, c\xE1c mode kh\xE1c v\u1EABn h\u1ECFi search/fetch." : "";
}

// src/sessions.ts
function renderSessions() {
  els.sessions.innerHTML = "";
  if (!state.sessions.length) {
    const div = document.createElement("div");
    div.className = "sessions-empty";
    div.textContent = "Ch\u01B0a c\xF3 phi\xEAn n\xE0o.";
    els.sessions.appendChild(div);
    return;
  }
  for (const session of state.sessions) {
    const btn = document.createElement("button");
    btn.className = "session" + (state.current && state.current.id === session.id ? " active" : "");
    btn.dataset.id = session.id;
    const busy = !!(session.time && session.time.busy && session.time.busy > 0);
    if (busy) btn.classList.add("busy");
    const model = session.model || {};
    const sub = session.location && session.location.directory || model.id || "";
    let waiting = false;
    for (const ask of state.asks.values()) {
      if (ask.sessionID === session.id) {
        waiting = true;
        break;
      }
    }
    btn.innerHTML = '<span class="dot"></span><span class="meta"><span class="title"></span><span class="sub"></span></span>';
    btn.querySelector(".title").textContent = session.title || "Phi\xEAn m\u1EDBi";
    const prefix = waiting ? "ch\u1EDD ph\xEA duy\u1EC7t \xB7 " : busy ? "\u0111ang ch\u1EA1y \xB7 " : "";
    btn.querySelector(".sub").textContent = prefix + ago(session.time && session.time.updated) + (sub ? " \xB7 " + sub : "");
    btn.title = sub;
    btn.addEventListener("click", () => selectSession(session.id));
    els.sessions.appendChild(btn);
  }
  setBusy(
    state.sessions.some(
      (s) => s.id === (state.current && state.current.id) && s.time && s.time.busy && s.time.busy > 0
    )
  );
}
async function loadSessions() {
  try {
    const payload = await api(
      "/api/session?order=desc&limit=100"
    );
    state.sessions = payload && payload.data || [];
    renderSessions();
    if (state.current) {
      const fresh = state.sessions.find((s) => s.id === state.current.id);
      if (fresh) {
        const wasBusy = !!(state.current.time && state.current.time.busy);
        const nowBusy = !!(fresh.time && fresh.time.busy);
        state.current = Object.assign({}, state.current, fresh);
        applySessionHeader();
        if (wasBusy && !nowBusy) {
          state.stopping = false;
          state.live = "";
          state.liveReasoning = "";
          scheduleReload(80);
        }
      } else {
        state.current = null;
        state.messages = [];
        applySessionHeader();
        renderMessages(true);
      }
    }
    const cur = state.current && state.sessions.find((s) => s.id === state.current.id);
    setBusy(!!(cur && cur.time && cur.time.busy));
    els.emptyStatus.textContent = backendLabel();
  } catch (err) {
    setStatusOff(err);
  }
}
async function openSession(id) {
  try {
    const switching = !state.current || state.current.id !== id;
    if (switching) {
      // Giữ local_ messages? Không: chúng thuộc phiên cũ.
      state.live = "";
      state.liveReasoning = "";
      state.stopping = false;
      state.stickBottom = true;
      state.scrollTop = 0;
    }
    const payload = await api(
      "/api/experimental/session/" + encodeURIComponent(id)
    );
    const data = payload && payload.data;
    if (!data) throw new Error("kh\xF4ng c\xF3 d\u1EEF li\u1EC7u phi\xEAn");
    state.current = data.session;
    const serverMessages = data.messages || [];
    state.messages = switching ? serverMessages : mergeLocalMessages(serverMessages);
    const busy = !!(state.current.time && state.current.time.busy);

    // Khi bận: phục hồi phần đang stream từ event log để refresh/poll không mất.
    if (busy) {
      const events = await fetchSessionEvents(id);
      const live = hydrateLiveFromEvents(events);
      // Ưu tiên nội dung đã nhận qua SSE (mới hơn), nhưng nếu rỗng thì lấy từ log.
      if (!state.live) state.live = live.content || "";
      if (!state.liveReasoning) state.liveReasoning = live.reasoning || "";
      // Nếu log có nhiều hơn (SSE bỏ lỡ), dùng log.
      if ((live.content || "").length >= (state.live || "").length) state.live = live.content || "";
      if ((live.reasoning || "").length >= (state.liveReasoning || "").length) state.liveReasoning = live.reasoning || "";
    } else {
      state.live = "";
      state.liveReasoning = "";
      state.stopping = false;
    }

    // Giữ vị trí cuộn/trạng thái bám đáy khi khôi phục đúng phiên đã lưu.
    const savedId = localStorage.getItem("fh.sessionId");
    const savedScroll = parseInt(localStorage.getItem("fh.scrollTop") || "0", 10);
    const savedStick = localStorage.getItem("fh.stickBottom");
    const restoringSame = switching && savedId === id;
    if (restoringSame) {
      state.scrollTop = savedScroll > 0 ? savedScroll : 0;
      state.stickBottom = savedStick === null ? (state.scrollTop <= 0) : (savedStick !== "0");
    } else if (switching) {
      state.stickBottom = true;
      state.scrollTop = 0;
    }
    const keepSavedScroll = restoringSame && !state.stickBottom && state.scrollTop > 0;

    state.currentSessionId = id;
    persistUIState();
    applySessionHeader();
    renderMessages(state.stickBottom);
    renderSessions();
    await Promise.all([syncAsks(), loadServerSettings()]);
    if (keepSavedScroll) {
      requestAnimationFrame(() => { els.messages.scrollTop = state.scrollTop; });
    }
    scheduleReload(0);
  } catch (err) {
    toast("Kh\xF4ng m\u1EDF \u0111\u01B0\u1EE3c phi\xEAn: " + err.message, true);
  }
}
function closeSidebar() {
  els.sidebar.classList.remove("open");
  if (els.overlay) els.overlay.classList.remove("show");
  const mb = document.getElementById("menuBtn");
  if (mb) mb.setAttribute("aria-expanded", "false");
}
function openSidebar() {
  els.sidebar.classList.add("open");
  if (els.overlay) els.overlay.classList.add("show");
  const mb = document.getElementById("menuBtn");
  if (mb) mb.setAttribute("aria-expanded", "true");
}
function selectSession(id) {
  closeSidebar();
  if (state.current && state.current.id === id && state.messages.length) {
    state.stickBottom = true;
    renderMessages(true);
    return;
  }
  openSession(id);
}
async function reloadCurrent() {
  if (!state.current || state.loading) return;
  state.loading = true;
  try {
    const payload = await api(
      "/api/experimental/session/" + encodeURIComponent(state.current.id)
    );
    const data = payload && payload.data;
    if (!data) return;
    state.current = data.session;
    const serverMessages = data.messages || [];
    const busy = !!(state.current.time && state.current.time.busy);
    state.messages = mergeLocalMessages(serverMessages);
    if (!busy) {
      state.live = "";
      state.liveReasoning = "";
      state.stopping = false;
    } else {
      // SSE có thể bỏ lỡ delta (mất kết nối/tab nền). Khôi phục từ event log
      // và dùng bản dài hơn để không mất phần đang stream sau refresh.
      const events = await fetchSessionEvents(state.current.id);
      const live = hydrateLiveFromEvents(events);
      if ((live.content || "").length >= (state.live || "").length) state.live = live.content || state.live || "";
      if ((live.reasoning || "").length >= (state.liveReasoning || "").length) state.liveReasoning = live.reasoning || state.liveReasoning || "";
    }
    // Also sync asks and server settings
    await Promise.all([syncAsks(), loadServerSettings()]);
    applySessionHeader();
    renderMessages(false);
    renderSessions();
    setBusy(busy);
    persistUIState();
  } catch (err) {
    if (err.status !== 401) console.warn("reload", err.message);
  } finally {
    state.loading = false;
  }
}
function scheduleReload(delay) {
  if (state.reloadTimer !== null) clearTimeout(state.reloadTimer);
  state.reloadTimer = window.setTimeout(
    reloadCurrent,
    delay === void 0 ? 280 : delay
  );
}
function applySessionHeader() {
  const session = state.current;
  if (!session) {
    els.title.textContent = "Harness Chat";
    els.dirText.textContent = "ch\u01B0a ch\u1ECDn phi\xEAn";
    els.rename.hidden = true;
    els.remove.hidden = true;
    els.stop.hidden = true;
    updateStrip();
    return;
  }
  els.title.textContent = session.title || "Phi\xEAn m\u1EDBi";
  els.dirText.textContent = session.location && session.location.directory || "";
  els.rename.hidden = false;
  els.remove.hidden = false;
  if (session.model) {
    setSelectValue(els.model, session.model.providerID, session.model.id);
  }
  if (session.agent) els.agent.value = session.agent;
  setBusy(!!(session.time && session.time.busy));
  updateStrip();
}
async function createSession(directory = "", model = null, retried = false) {
  const body = {};
  const dir = (directory || state.defaultDir || state.serverDir || "").trim();
  if (dir) body.location = { directory: dir };
  let payload;
  try {
    payload = await api("/api/session", {
      method: "POST",
      body
    });
  } catch (err) {
    const pathError = err && err.status === 400 && /thư mục|root|directory/i.test(err.message || "");
    if (!retried && dir && pathError) {
      toast("\u0110\u01B0\u1EDDng d\u1EABn kh\xF4ng d\xF9ng \u0111\u01B0\u1EE3c, th\u1EED workspace m\u1EB7c \u0111\u1ECBnh");
      state.defaultDir = state.serverDir || "";
      localStorage.setItem("fh.dir", state.defaultDir);
      els.defaultDir.value = state.defaultDir;
      els.newDir.value = state.defaultDir;
      return createSession("", model, true);
    }
    throw err;
  }
  const session = payload && payload.data;
  if (!session) throw new Error("backend kh\xF4ng tr\u1EA3 phi\xEAn");
  if (session.location && session.location.directory) {
    state.defaultDir = session.location.directory;
    localStorage.setItem("fh.dir", state.defaultDir);
  }
  state.sessions.unshift(session);
  renderSessions();
  await openSession(session.id);
  if (model && model.providerID && model.modelID) {
    await setModel(model, true);
  }
  return session;
}
function renderAttachPreview() {
  const box = els.attachPreview;
  box.innerHTML = "";
  if (!state.pendingImages.length) { box.classList.remove("has-items"); return; }
  box.classList.add("has-items");
  state.pendingImages.forEach((src, i) => {
    const wrap = document.createElement("div");
    wrap.className = "attach-item";
    const img = document.createElement("img");
    img.src = src;
    img.className = "attach-thumb";
    const btn = document.createElement("button");
    btn.textContent = "×";
    btn.title = "Bỏ ảnh";
    btn.className = "attach-remove";
    btn.onclick = () => { state.pendingImages.splice(i, 1); renderAttachPreview(); persistUIState(); };
    wrap.append(img, btn);
    box.appendChild(wrap);
  });
}
async function addImageFiles(files) {
  for (const file of Array.from(files || [])) {
    if (!file.type || !file.type.startsWith("image/")) continue;
    const dataUrl = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onerror = () => reject(new Error("không đọc được ảnh"));
      reader.onload = () => resolve(String(reader.result || ""));
      reader.readAsDataURL(file);
    });
    if (dataUrl.startsWith("data:image/")) state.pendingImages.push(dataUrl);
  }
  renderAttachPreview();
  persistUIState();
}
async function sendPrompt() {
  const text = els.prompt.value.trim();
  const images = state.pendingImages.slice();
  if (!text && !images.length) return;
  els.send.disabled = true;
  try {
    let session = state.current;
    if (!session) {
      session = await createSession(state.defaultDir || "", currentModel());
    }
    const id = session.id;
    await api("/api/session/" + encodeURIComponent(id) + "/prompt", {
      method: "POST",
      body: { text, images }
    });
    els.prompt.value = "";
    state.draftPrompt = "";
    state.pendingImages.length = 0;
    renderAttachPreview();
    autosize();
    state.messages.push({
      id: "local_" + Date.now(),
      type: "user",
      text: text || "[image]",
      images: images.map((url) => ({ type: "image_url", image_url: { url } })),
      time: { created: Date.now() }
    });
    state.live = "";
    state.liveReasoning = "";
    state.stickBottom = true;
    renderMessages(true);
    setBusy(true);
    scheduleReload(700);
    window.setTimeout(loadSessions, 900);
    persistUIState();
  } catch (err) {
    toast("G\u1EEDi l\u1ED7i: " + err.message, true);
  } finally {
    els.send.disabled = false;
    els.prompt.focus();
  }
}
async function interrupt() {
  if (!state.current || state.stopping) return;
  state.stopping = true;
  setBusy(true);
  try {
    await api(
      "/api/session/" + encodeURIComponent(state.current.id) + "/interrupt",
      { method: "POST" }
    );
    toast("Đã yêu cầu dừng (sẽ dừng tại điểm an toàn)");
    scheduleReload(400);
    window.setTimeout(loadSessions, 500);
  } catch (err) {
    state.stopping = false;
    refreshStatus();
    toast("Dừng lỗi: " + err.message, true);
  }
}
async function renameSession() {
  if (!state.current) return;
  const title = window.prompt("T\xEAn phi\xEAn", state.current.title || "");
  if (title === null) return;
  try {
    const payload = await api(
      "/api/session/" + encodeURIComponent(state.current.id),
      { method: "PATCH", body: { title: title.trim() || "Phi\xEAn m\u1EDBi" } }
    );
    state.current = payload && payload.data || state.current;
    applySessionHeader();
    await loadSessions();
  } catch (err) {
    toast("\u0110\u1ED5i t\xEAn l\u1ED7i: " + err.message, true);
  }
}
async function deleteSession() {
  if (!state.current) return;
  if (!window.confirm('Xo\xE1 phi\xEAn "' + (state.current.title || "") + '"?')) {
    return;
  }
  try {
    await api("/api/session/" + encodeURIComponent(state.current.id), {
      method: "DELETE"
    });
    state.current = null;
    state.messages = [];
    state.live = "";
    state.liveReasoning = "";
    clearPersistedSessionState();
    applySessionHeader();
    renderMessages(true);
    await loadSessions();
    toast("\u0110\xE3 xo\xE1 phi\xEAn");
  } catch (err) {
    toast("Xo\xE1 l\u1ED7i: " + err.message, true);
  }
}

// src/settings.ts
function fillSettingsModels() {
  const data = state.serverSettings;
  els.settingsModel.innerHTML = "";
  if (!data) return;
  const providerId = els.settingsProvider.value;
  if (!providerId) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "T\u1EF1 \u0111\u1ED9ng theo route";
    els.settingsModel.appendChild(opt);
    return;
  }
  const provider = (data.providers || []).find((row) => row.id === providerId);
  const models = provider && provider.models || [];
  if (!models.length) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "(provider kh\xF4ng c\xF3 model trong catalog)";
    els.settingsModel.appendChild(opt);
    return;
  }
  for (const id of models) {
    const opt = document.createElement("option");
    opt.value = id;
    opt.textContent = id;
    els.settingsModel.appendChild(opt);
  }
  const wanted = data.pinned && data.provider === providerId ? data.model : "";
  if (wanted && models.includes(wanted)) els.settingsModel.value = wanted;
  if (!els.settingsModel.value && els.settingsModel.options.length) {
    els.settingsModel.selectedIndex = 0;
  }
}
function renderKeyRows(providers) {
  els.keyList.innerHTML = "";
  const keyed = providers.filter((row) => row.needs_key);
  if (!keyed.length) {
    const note = document.createElement("p");
    note.className = "note";
    note.textContent = "Kh\xF4ng c\xF3 provider n\xE0o c\u1EA7n token.";
    els.keyList.appendChild(note);
    return;
  }
  for (const provider of keyed) {
    const row = document.createElement("div");
    row.className = "key-row";
    const name = document.createElement("div");
    name.className = "key-name";
    name.textContent = provider.id;
    const stateEl = document.createElement("div");
    stateEl.className = "key-state";
    const cleared = state.keyClears.has(provider.id);
    const has = !!provider.has_key && !cleared;
    stateEl.textContent = cleared ? "s\u1EBD xo\xE1 khi l\u01B0u" : has ? "\u0111\xE3 l\u01B0u token" : "ch\u01B0a c\xF3 token";
    if (has) stateEl.classList.add("ok");
    const url = document.createElement("div");
    url.className = "key-url";
    url.textContent = (provider.base_url || "") + (provider.key_env ? " \xB7 " + provider.key_env : "");
    const input = document.createElement("input");
    input.type = "password";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.value = state.keyDrafts[provider.id] || "";
    input.placeholder = has ? "d\xE1n token m\u1EDBi \u0111\u1EC3 thay\u2026" : "d\xE1n token\u2026";
    input.addEventListener("input", () => {
      state.keyDrafts[provider.id] = input.value;
      if (input.value) {
        state.keyClears.delete(provider.id);
        if (provider.has_key) {
          stateEl.textContent = "s\u1EBD c\u1EADp nh\u1EADt khi l\u01B0u";
          stateEl.classList.add("ok");
        }
      } else if (provider.has_key && !state.keyClears.has(provider.id)) {
        stateEl.textContent = "\u0111\xE3 l\u01B0u token";
        stateEl.classList.add("ok");
      }
    });
    row.append(name, stateEl, url, input);
    if (provider.has_key) {
      const clear = document.createElement("button");
      clear.type = "button";
      clear.className = "key-clear";
      clear.textContent = "Xo\xE1 token \u0111\xE3 l\u01B0u";
      clear.addEventListener("click", () => {
        state.keyClears.add(provider.id);
        delete state.keyDrafts[provider.id];
        input.value = "";
        stateEl.textContent = "s\u1EBD xo\xE1 khi l\u01B0u";
        stateEl.classList.remove("ok");
      });
      row.appendChild(clear);
    }
    els.keyList.appendChild(row);
  }
}
function renderServerSettings() {
  const data = state.serverSettings;
  els.keyList.innerHTML = "";
  els.settingsProvider.innerHTML = "";
  if (!data) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "Backend ch\u01B0a h\u1ED7 tr\u1EE3 c\xE0i \u0111\u1EB7t server";
    els.settingsProvider.appendChild(opt);
    els.settingsModel.innerHTML = "";
    els.settingsPath.textContent = "B\u1EA3n backend n\xE0y ch\u01B0a c\xF3 /api/settings. Ch\u1EC9 l\u01B0u \u0111\u01B0\u1EE3c c\u1EA5u h\xECnh k\u1EBFt n\u1ED1i tr\xEAn tr\xECnh duy\u1EC7t.";
    updateModeBadge("");
    return;
  }
  const auto = document.createElement("option");
  auto.value = "";
  auto.textContent = "T\u1EF1 \u0111\u1ED9ng (route " + (data.route || "coding-free") + ")";
  els.settingsProvider.appendChild(auto);
  const providers = Array.isArray(data.providers) ? data.providers : [];
  for (const provider of providers) {
    const opt = document.createElement("option");
    opt.value = provider.id;
    const flag = provider.needs_key ? provider.has_key ? " \u2022 \u0111\xE3 c\xF3 token" : " \u2022 c\u1EA7n token" : " \u2022 kh\xF4ng c\u1EA7n token";
    opt.textContent = provider.id + flag;
    els.settingsProvider.appendChild(opt);
  }
  els.settingsProvider.value = data.pinned ? data.provider || "" : "";
  fillSettingsModels();
  els.settingsApproval.value = data.approval || "suggest";
  updateModeBadge(data.approval);
  els.settingsReasoning.checked = state.reasoning;
  els.settingsStream.checked = data.stream !== false;
  els.settingsPath.textContent = "Token l\u01B0u tr\xEAn server t\u1EA1i " + (data.settings_path || "settings.json") + " (kh\xF4ng hi\u1EC3n th\u1ECB l\u1EA1i sau khi l\u01B0u).";
  renderKeyRows(providers);
}
async function loadServerSettings() {
  try {
    const payload = await api("/api/settings");
    state.serverSettings = payload && payload.data || null;
    state.serverSettingsOk = !!state.serverSettings;
  } catch (err) {
    state.serverSettings = null;
    state.serverSettingsOk = false;
    if (err.status !== 401 && err.status !== 404) {
      console.warn("settings", err.message);
    }
  }
  renderServerSettings();
  return state.serverSettings;
}
async function saveServerSettings() {
  if (!state.serverSettingsOk) return;
  const body = {
    provider: els.settingsProvider.value,
    model: els.settingsModel.value,
    approval: els.settingsApproval.value,
    reasoning: els.settingsReasoning.checked,
    stream: els.settingsStream.checked,
    api_keys: {},
    clear_api_keys: Array.from(state.keyClears)
  };
  for (const [provider, value] of Object.entries(state.keyDrafts)) {
    if (value) body.api_keys[provider] = value;
  }
  const payload = await api("/api/settings", {
    method: "POST",
    body
  });
  state.serverSettings = payload && payload.data || state.serverSettings;
  state.keyDrafts = {};
  state.keyClears = /* @__PURE__ */ new Set();
  applyReasoning(body.reasoning);
  renderServerSettings();
}

// src/ask.ts
function normalizeAsk(raw, kind) {
  const options = Array.isArray(raw.options) ? raw.options.map((value) => String(value)) : [];
  return {
    id: String(raw.id || ""),
    sessionID: String(raw.sessionID || ""),
    kind,
    action: String(raw.action || ""),
    detail: String(raw.detail || ""),
    question: String(raw.question || ""),
    options,
    queuedAt: Date.now()
  };
}
function queueAsk(raw, kind) {
  const request = normalizeAsk(raw || {}, kind);
  if (!request.id || state.askDone.has(request.id) || state.asks.has(request.id)) return;
  state.asks.set(request.id, request);
  pumpAsk();
  refreshStatus();
}
function dropAsk(id) {
  if (!id) return;
  state.asks.delete(String(id));
  if (state.askActive && state.askActive.id === String(id)) {
    state.askActive = null;
    if (!state.askSending && els.askDialog.open) els.askDialog.close();
    pumpAsk();
  }
  refreshStatus();
}
function pumpAsk() {
  if (state.askActive || state.askSending) return;
  const first = state.asks.values().next();
  if (first.done) {
    if (els.askDialog.open) els.askDialog.close();
    refreshStatus();
    return;
  }
  const request = first.value;
  state.askActive = request;
  const approval = request.kind === "approval";
  els.askTitle.textContent = approval ? "C\u1EA7n ph\xEA duy\u1EC7t" : "Agent c\u1EA7n b\u1EA1n tr\u1EA3 l\u1EDDi";
  els.askSession.textContent = request.sessionID
    ? "Phi\xEAn " + request.sessionID.slice(-10)
    : "";
  els.askDetail.textContent = approval
    ? (request.action || "tool") + (request.detail ? "\n\n" + request.detail : "")
    : request.question || "(kh\xF4ng c\xF3 n\u1ED9i dung c\xE2u h\u1ECFi)";
  els.askOptions.innerHTML = "";
  for (const option of request.options) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "btn ask-option";
    button.textContent = option;
    button.addEventListener("click", () => replyAsk(option));
    els.askOptions.appendChild(button);
  }
  els.askInputWrap.hidden = approval;
  els.askInput.value = "";
  els.askDeny.textContent = approval ? "T\u1EEB ch\u1ED1i" : "B\u1ECF qua";
  els.askSend.textContent = approval ? "Cho ph\xE9p" : "G\u1EEDi";
  els.askSend.disabled = false;
  els.askDeny.disabled = false;
  if (!els.askDialog.open) {
    if (typeof els.askDialog.showModal === "function") {
      try {
        els.askDialog.showModal();
      } catch {
        els.askDialog.setAttribute("open", "");
      }
    } else {
      els.askDialog.setAttribute("open", "");
    }
  }
  // Không auto-focus nút Cho phép: Enter/space từ bàn phím có thể vô tình
  // chấp nhận quyền. Focus vào dialog; form thì focus ô nhập.
  try {
    els.askDialog.focus();
  } catch {
  }
  if (!approval) els.askInput.focus();
  refreshStatus();
}
async function replyAsk(value) {
  const request = state.askActive;
  if (!request || state.askSending) return;
  state.askSending = true;
  els.askSend.disabled = true;
  els.askDeny.disabled = true;
  const approval = request.kind === "approval";
  const url = approval
    ? "/api/session/" + encodeURIComponent(request.sessionID) + "/permission/" + encodeURIComponent(request.id) + "/reply"
    : "/api/session/" + encodeURIComponent(request.sessionID) + "/form/" + encodeURIComponent(request.id) + "/reply";
  const body = approval
    ? { approved: value === true }
    : { answer: value === null || value === void 0 ? null : String(value) };
  try {
    await api(url, { method: "POST", body });
    state.askDone.add(request.id);
  } catch (err) {
    if (err.status === 404) state.askDone.add(request.id);
    else toast("G\u1EEDi c\xE2u tr\u1EA3 l\u1EDDi l\u1ED7i: " + err.message, true);
  } finally {
    state.asks.delete(request.id);
    state.askActive = null;
    state.askSending = false;
    if (els.askDialog.open) els.askDialog.close();
    pumpAsk();
    refreshStatus();
  }
}
async function syncAsks() {
  if (state.askSyncing) return;
  state.askSyncing = true;
  try {
    const [approvals, forms] = await Promise.all([
      api("/api/chat/approvals"),
      api("/api/chat/forms")
    ]);
    const seen = /* @__PURE__ */ new Set();
    for (const [rows, kind] of [
      [approvals && approvals.data, "approval"],
      [forms && forms.data, "form"]
    ]) {
      if (!Array.isArray(rows)) continue;
      for (const row of rows) {
        if (!row || !row.id) continue;
        seen.add(String(row.id));
        queueAsk(row, kind);
      }
    }
    const now = Date.now();
    for (const [id, request] of state.asks) {
      if (!seen.has(id) && now - request.queuedAt > 5e3) {
        state.asks.delete(id);
        if (state.askActive && state.askActive.id === id) {
          state.askActive = null;
          if (els.askDialog.open) els.askDialog.close();
        }
      }
    }
    pumpAsk();
    refreshStatus();
  } catch (err) {
    if (err.status !== 401) console.warn("sync asks", err.message);
  } finally {
    state.askSyncing = false;
  }
}
els.askSend.addEventListener("click", () => {
  const request = state.askActive;
  if (!request) return;
  if (request.kind === "approval") {
    replyAsk(true);
    return;
  }
  const value = els.askInput.value.trim();
  if (!value) {
    toast("Ch\u1ECDn m\u1ED9t l\u1EF1a ch\u1ECDn ho\u1EB7c nh\u1EADp c\xE2u tr\u1EA3 l\u1EDDi", true);
    return;
  }
  replyAsk(value);
});
els.askDeny.addEventListener("click", () => {
  const request = state.askActive;
  if (!request) return;
  replyAsk(request.kind === "form" ? null : false);
});
els.askInput.addEventListener("keydown", (event) => {
  if (event.key === "Enter") {
    event.preventDefault();
    els.askSend.click();
  }
});
els.askDialog.addEventListener("cancel", (event) => {
  event.preventDefault();
  els.askDeny.click();
});

// src/sse.ts
function openSSE() {
  if (state.sse) {
    try {
      state.sse.close();
    } catch {
    }
    state.sse = null;
  }
  if (!window.EventSource) return;
  let url;
  try {
    const u = new URL(apiUrl("/api/event"));
    if (state.secret) u.searchParams.set("token", state.secret);
    url = u.toString();
  } catch {
    return;
  }
  let source;
  try {
    source = new EventSource(url);
  } catch {
    return;
  }
  state.sse = source;
  source.onopen = () => {
    state.sseOk = true;
    state.connError = "";
    refreshStatus();
  };
  source.onerror = () => {
    state.sseOk = false;
    state.connError = "m\u1EA5t k\u1EBFt n\u1ED1i (v\u1EABn \u0111ang polling)";
    refreshStatus();
  };
  source.onmessage = (event) => {
    let payload;
    try {
      payload = JSON.parse(event.data);
    } catch {
      return;
    }
    const type = payload && payload.type;
    const data = payload && payload.data || {};
    if (type === "server.connected") {
      state.sseOk = true;
      state.connError = "";
      refreshStatus();
      syncAsks();
      return;
    }
    if (type === "assistant.delta") {
      if (state.current && data.sessionID === state.current.id) {
        if (data.kind === "content") {
          state.live += data.text || "";
          updateLiveNode();
        } else if (data.kind === "reasoning") {
          state.liveReasoning += data.text || "";
          updateLiveNode();
        }
      }
      return;
    }
    if (type === "approval.requested") {
      queueAsk(data, "approval");
      return;
    }
    if (type === "form.requested") {
      queueAsk(data, "form");
      return;
    }
    if (type === "approval.decided" || type === "form.decided") {
      dropAsk(data.id);
      return;
    }
    if (type !== "session.updated") return;
    if (state.current && data.sessionID === state.current.id) {
      if (data.running === true) {
        setBusy(true);
      } else if (data.running === false) {
        state.stopping = false;
        setBusy(false);
      }
      if (data.interrupt) {
        state.stopping = true;
        refreshStatus();
        updateLiveNode();
        scheduleReload(80);
        // KHÔNG gọi setBusy(true) lần nữa - SSE sẽ xử lý busy=false sau khi interrupt xong
      }
      scheduleReload(120);
    }
    loadSessions();
  };
}
function startPolling() {
  if (state.pollTimer !== null) clearInterval(state.pollTimer);
  state.pollTimer = window.setInterval(async () => {
    if (document.hidden) return;
    await syncAsks().catch(() => {
    });
    await loadSessions().catch(() => {
    });
    if (state.current && (state.busy || state.sseOk === false)) {
      await reloadCurrent();
    }
  }, 2e3);
}

// src/theme.ts
function applyTheme(theme) {
  state.theme = theme === "light" ? "light" : "dark";
  document.documentElement.setAttribute("data-theme", state.theme);
  localStorage.setItem("fh.theme", state.theme);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) {
    meta.setAttribute(
      "content",
      state.theme === "light" ? "#f6f7f8" : "#0b0f14"
    );
  }
  els.themeLabel.textContent = state.theme === "light" ? "N\u1EC1n t\u1ED1i" : "N\u1EC1n s\xE1ng";
}

// src/main.ts
async function boot() {
  applyTheme(state.theme);
  consumeUrlToken();
  restoreUIState(); // Restore persisted UI state
  els.apiBase.value = state.base === location.origin ? "" : state.base;
  els.apiBase.placeholder = location.origin;
  els.apiSecret.value = state.secret;
  els.defaultDir.value = state.defaultDir;
  els.newDir.value = state.defaultDir;
  els.prompt.value = state.draftPrompt || "";
  renderAttachPreview();
  // Don't force scroll to bottom on initial render - let restoreUIState handle scroll position
  renderMessages(false);
  await loadInfo();
  await Promise.all([loadModels(), loadAgents(), loadServerSettings()]);
  await loadSessions();
  
  // Restore session if we have a persisted session ID
  let sessionOpened = false;
  if (state.currentSessionId) {
    const session = state.sessions.find(s => s.id === state.currentSessionId);
    if (session) {
      await openSession(session.id);
      sessionOpened = true;
    }
  }
  
  if (!sessionOpened && state.sessions.length) {
    await openSession(state.sessions[0].id);
  }
  
  openSSE();
  startPolling();
  await Promise.all([syncAsks(), loadServerSettings(), loadInfo(), loadModels(), loadAgents()]);
  state.restored = true;
}
els.messages.addEventListener("scroll", () => {
  state.stickBottom = isNearBottom();
  state.scrollTop = els.messages.scrollTop;
  persistUIState();
});
els.send.addEventListener("click", sendPrompt);
els.prompt.addEventListener("input", () => {
  autosize();
  state.draftPrompt = els.prompt.value;
  persistUIState();
});
els.prompt.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    sendPrompt();
  }
});
if (els.attachBtn && els.imageInput) {
  els.attachBtn.addEventListener("click", () => els.imageInput.click());
  els.imageInput.addEventListener("change", async () => {
    if (els.imageInput.files?.length) {
      await addImageFiles(els.imageInput.files);
      els.imageInput.value = "";
    }
  });
}
els.stop.addEventListener("click", interrupt);
els.rename.addEventListener("click", renameSession);
els.remove.addEventListener("click", deleteSession);
els.themeBtn.addEventListener(
  "click",
  () => applyTheme(state.theme === "light" ? "dark" : "light")
);
els.model.addEventListener("change", () => {
  const model = currentModel();
  if (model) setModel(model);
});
els.agent.addEventListener("change", () => setAgent(els.agent.value));
byId("newBtn").addEventListener("click", () => {
  els.newDir.value = state.current && state.current.location && state.current.location.directory || state.defaultDir || state.serverDir || "";
  if (state.models.length && els.newModel.options.length) {
    els.newModel.value = els.model.value || els.newModel.options[0].value;
  }
  els.newDialog.showModal();
  window.setTimeout(() => els.newDir.focus(), 50);
});
byId("createBtn").addEventListener(
  "click",
  async (event) => {
    event.preventDefault();
    const directory = els.newDir.value.trim();
    const modelValue = els.newModel.value || "";
    const index = modelValue.indexOf("\0");
    const model = index >= 0 ? {
      providerID: modelValue.slice(0, index),
      modelID: modelValue.slice(index + 1)
    } : null;
    els.newDialog.close();
    try {
      await createSession(directory, model);
      closeSidebar();
      toast("\u0110\xE3 t\u1EA1o phi\xEAn");
      els.prompt.focus();
    } catch (err) {
      toast("T\u1EA1o phi\xEAn l\u1ED7i: " + err.message, true);
    }
  }
);
byId("newCancel").addEventListener(
  "click",
  () => els.newDialog.close()
);
byId("settingsBtn").addEventListener("click", async () => {
  els.apiBase.value = state.base === location.origin ? "" : state.base;
  els.apiSecret.value = state.secret;
  els.defaultDir.value = state.defaultDir;
  state.keyDrafts = {};
  state.keyClears = /* @__PURE__ */ new Set();
  document.querySelectorAll("#settingsDialog .tab").forEach((tab) => {
    tab.classList.toggle("active", tab.dataset.tab === "conn");
  });
  document.querySelectorAll("#settingsDialog .tab-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.dataset.panel === "conn");
  });
  els.settingsDialog.showModal();
  await loadServerSettings();
});
document.querySelectorAll("#settingsDialog .tab").forEach((tab) => {
  tab.addEventListener("click", () => {
    document.querySelectorAll("#settingsDialog .tab").forEach((item) => {
      item.classList.toggle("active", item === tab);
    });
    document.querySelectorAll("#settingsDialog .tab-panel").forEach((panel) => {
      panel.classList.toggle("active", panel.dataset.panel === tab.dataset.tab);
    });
  });
});
els.settingsProvider.addEventListener("change", fillSettingsModels);
els.settingsReasoning.addEventListener(
  "change",
  () => applyReasoning(els.settingsReasoning.checked)
);
byId("saveSettings").addEventListener(
  "click",
  async (event) => {
    event.preventDefault();
    const base = els.apiBase.value.trim() || location.origin;
    const nextBase = base.replace(/\/+$/, "");
    const nextSecret = els.apiSecret.value.trim();
    const connectionChanged = nextBase !== state.base || nextSecret !== state.secret;
    state.base = nextBase;
    state.secret = nextSecret;
    state.defaultDir = els.defaultDir.value.trim();
    localStorage.setItem("fh.api", state.base);
    localStorage.setItem("fh.secret", state.secret);
    localStorage.setItem("fh.dir", state.defaultDir);
    let saved = false;
    try {
      await saveServerSettings();
      saved = true;
    } catch (err) {
      toast("L\u01B0u c\xE0i \u0111\u1EB7t AI l\u1ED7i: " + err.message, true);
      return;
    }
    els.settingsDialog.close();
    toast(saved ? "\u0110\xE3 l\u01B0u c\xE0i \u0111\u1EB7t" : "\u0110\xE3 l\u01B0u k\u1EBFt n\u1ED1i");
    if (connectionChanged) {
      state.current = null;
      state.messages = [];
      state.live = "";
      if (state.reloadTimer !== null) clearTimeout(state.reloadTimer);
      openSSE();
      await Promise.all([loadModels(), loadAgents(), loadInfo()]);
      await loadSessions();
      if (state.sessions.length) await openSession(state.sessions[0].id);
      else renderMessages(true);
    }
  }
);
byId("settingsCancel").addEventListener("click", () => {
  els.settingsDialog.close();
  applyReasoning(localStorage.getItem("fh.reasoning") !== "0");
});
byId("refreshBtn").addEventListener("click", async () => {
  await fullRefresh();
  toast("\u0110\xE3 t\u1EA3i l\u1EA1i");
});

async function fullRefresh() {
  // Đồng bộ toàn bộ trạng thái cần thiết từ server (session, transcript, model/agent, settings, ask, info).
  const prev = state.current ? state.current.id : state.currentSessionId;
  await Promise.all([
    loadInfo(),
    loadModels(),
    loadAgents(),
    loadServerSettings(),
    loadSessions(),
    syncAsks()
  ]);
  const next = (state.current && state.current.id) || prev;
  if (next) {
    const exists = state.sessions.find((s) => s.id === next);
    if (exists) {
      await openSession(next);
    } else if (state.sessions.length) {
      await openSession(state.sessions[0].id);
    } else {
      state.current = null;
      state.messages = [];
      applySessionHeader();
      renderMessages(true);
    }
  }
  // Reconnect SSE if needed
  if (!state.sseOk) {
    openSSE();
  }
}
byId("menuBtn").addEventListener("click", () => {
  if (els.sidebar.classList.contains("open")) closeSidebar();
  else openSidebar();
});
if (els.overlay) {
  els.overlay.addEventListener("click", closeSidebar);
}
els.messages.addEventListener("click", (event) => {
  if (event.target === els.messages) closeSidebar();
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    persistUIState();
  } else {
    fullRefresh();
  }
});
window.addEventListener("beforeunload", () => {
  try { persistUIState(); } catch {}
});
boot().catch((err) => {
  setStatusOff(err);
  toast("Kh\xF4ng k\u1EBFt n\u1ED1i \u0111\u01B0\u1EE3c backend: " + err.message, true);
});

function shellStatusLabel(status, runningCount) {
  if (runningCount > 0) return "đang chạy";
  if (status === "error") return "lỗi";
  if (status === "interrupted") return "đã dừng";
  return "xong";
}
function renderShellDock() {
  const dock = els.shellDock;
  if (!dock) return;
  const groups = collectShellGroups().filter((g) => g.running > 0);
  if (!groups.length) {
    dock.hidden = true;
    dock.innerHTML = "";
    dock.dataset.sig = "";
    return;
  }
  const runningTotal = groups.reduce((n, g) => n + g.running, 0);
  const sig = JSON.stringify({
    runningTotal,
    stopping: !!state.stopping,
    panel: !!state.shellDockPanelOpen,
    groups: groups.map((g) => ({
      key: g.key,
      running: g.running,
      count: g.items.length,
      open: !!state.shellDockOpen.has(g.key),
      lastStatus: g.last && g.last.status,
      lastOut: ((g.last && g.last.part && g.last.part.state && Array.isArray(g.last.part.state.content))
        ? g.last.part.state.content.map((b) => (b && b.text) || "").join("") : "").length,
      cmd: g.command,
    })),
  });
  if (dock.dataset.sig === sig) return;
  dock.dataset.sig = sig;
  dock.hidden = false;
  dock.innerHTML = "";

  const panel = document.createElement("div");
  panel.className = "shell-panel";
  panel.hidden = !state.shellDockPanelOpen;

  const head = document.createElement("div");
  head.className = "shell-panel-head";
  const title = document.createElement("div");
  title.className = "shell-panel-title";
  title.textContent = "Shell đang chạy";
  const sub = document.createElement("div");
  sub.className = "shell-panel-sub";
  sub.textContent = runningTotal + " lệnh";
  const actions = document.createElement("div");
  actions.className = "shell-panel-actions";
  const stopBtn = document.createElement("button");
  stopBtn.className = "shell-mini-btn danger";
  stopBtn.type = "button";
  stopBtn.textContent = state.stopping ? "Đang dừng…" : "Dừng";
  stopBtn.disabled = !!state.stopping;
  stopBtn.addEventListener("click", (e) => { e.stopPropagation(); void interrupt(); });
  const closeBtn = document.createElement("button");
  closeBtn.className = "shell-mini-btn";
  closeBtn.type = "button";
  closeBtn.textContent = "Thu gọn";
  closeBtn.addEventListener("click", (e) => { e.stopPropagation(); state.shellDockPanelOpen = false; renderShellDock(); });
  actions.append(stopBtn, closeBtn);
  head.append(title, sub, actions);
  panel.appendChild(head);

  const body = document.createElement("div");
  body.className = "shell-panel-body";
  for (const g of groups) {
    const group = document.createElement("div");
    const hasManual = state.shellDockOpen.has(g.key) || state.shellDockOpen.has("!" + g.key);
    const isOpen = state.shellDockOpen.has(g.key) || (!hasManual && g.items.length === 1);
    group.className = "shell-group" + (isOpen ? " open" : "");

    const ghead = document.createElement("div");
    ghead.className = "shell-group-head";
    const cmd = document.createElement("div");
    cmd.className = "shell-group-cmd";
    cmd.textContent = g.command;
    cmd.title = g.command;
    const count = document.createElement("span");
    count.className = "shell-group-count";
    count.textContent = "x" + g.items.length;
    const st = document.createElement("span");
    st.className = "shell-group-status " + (g.running ? "running" : "");
    st.textContent = shellStatusLabel(g.last && g.last.status, g.running);
    const toggle = document.createElement("span");
    toggle.className = "shell-group-toggle";
    toggle.textContent = isOpen ? "▾" : "▸";
    ghead.append(cmd, count, st, toggle);
    ghead.addEventListener("click", () => {
      const hasManual = state.shellDockOpen.has(g.key) || state.shellDockOpen.has("!" + g.key);
      const currentlyOpen = state.shellDockOpen.has(g.key) || (!hasManual && g.items.length === 1);
      if (currentlyOpen) {
        state.shellDockOpen.delete(g.key);
        state.shellDockOpen.add("!" + g.key);
      } else {
        state.shellDockOpen.delete("!" + g.key);
        state.shellDockOpen.add(g.key);
      }
      renderShellDock();
    });
    group.appendChild(ghead);

    const gbody = document.createElement("div");
    gbody.className = "shell-group-body";
    g.items.forEach((item, idx) => {
      const inst = document.createElement("div");
      inst.className = "shell-instance";
      const ititle = document.createElement("div");
      ititle.className = "shell-instance-title";
      const left = document.createElement("span");
      left.textContent = g.items.length > 1 ? ("Lần chạy " + (idx + 1)) : "Tiến trình";
      const right = document.createElement("span");
      right.className = "shell-group-status " + (item.status === "running" ? "running" : "");
      right.textContent = shellStatusLabel(item.status, item.status === "running" ? 1 : 0);
      ititle.append(left, right);
      inst.appendChild(ititle);

      const inputWrap = document.createElement("div");
      inputWrap.className = "shell-kv";
      const inLabel = document.createElement("div");
      inLabel.className = "shell-kv-label";
      inLabel.textContent = "Input";
      const inPre = document.createElement("pre");
      inPre.textContent = item.command || "(không có command)";
      inputWrap.append(inLabel, inPre);
      inst.appendChild(inputWrap);

      const outputWrap = document.createElement("div");
      outputWrap.className = "shell-kv";
      const outLabel = document.createElement("div");
      outLabel.className = "shell-kv-label";
      outLabel.textContent = "Output";
      const outPre = document.createElement("pre");
      const output = item.part && item.part.state && Array.isArray(item.part.state.content)
        ? item.part.state.content.map((b) => (b && b.text) || "").join("")
        : "";
      outPre.textContent = output || (item.status === "running" ? "Đang chạy..." : "(không có output)");
      outputWrap.append(outLabel, outPre);
      inst.appendChild(outputWrap);

      if (item.part && item.part.state && item.part.state.error && item.part.state.error.message) {
        const errWrap = document.createElement("div");
        errWrap.className = "shell-kv";
        const errLabel = document.createElement("div");
        errLabel.className = "shell-kv-label";
        errLabel.textContent = "Lỗi";
        const errPre = document.createElement("pre");
        errPre.textContent = item.part.state.error.message;
        errWrap.append(errLabel, errPre);
        inst.appendChild(errWrap);
      }
      gbody.appendChild(inst);
    });
    group.appendChild(gbody);
    body.appendChild(group);
  }
  panel.appendChild(body);

  const fab = document.createElement("button");
  fab.className = "shell-fab";
  fab.type = "button";
  fab.title = "Shell đang chạy (" + runningTotal + ")";
  fab.setAttribute("aria-label", "Mở shell đang chạy");
  fab.addEventListener("click", () => {
    state.shellDockPanelOpen = !state.shellDockPanelOpen;
    renderShellDock();
  });
  const fabIcon = document.createElement("img");
  fabIcon.className = "ui-icon";
  fabIcon.src = "/web/icons/icon-tool-bash.svg";
  fabIcon.alt = "";
  fab.appendChild(fabIcon);
  const badge = document.createElement("span");
  badge.className = "shell-fab-badge";
  badge.textContent = String(runningTotal);
  fab.appendChild(badge);
  const spin = document.createElement("span");
  spin.className = "shell-fab-spinner";
  fab.appendChild(spin);

  dock.append(panel, fab);
}
