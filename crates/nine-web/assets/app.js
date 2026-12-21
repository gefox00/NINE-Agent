let ws = null;
let curAssistantDiv = null;
let curContentEl = null;
let curReasonEl = null;
let pendingReqId = null;
let webToken = sessionStorage.getItem("nine_web_token") || "";
let authRequired = false;
let activeSessionId = null;
let activeSessionTitle = "";
let sessionBusy = false;

function authHeaders() {
  return webToken ? { Authorization: `Bearer ${webToken}` } : {};
}
async function apiFetch(url, opts = {}) {
  const r = await fetch(url, { credentials: "same-origin", ...opts, headers: { ...(opts.headers || {}), ...authHeaders() } });
  if (r.status === 401) {
    authRequired = true;
    document.getElementById("loginGate").style.display = "flex";
    document.getElementById("loginErr").textContent = "トークンを入力してください。";
    throw new Error("unauthorized");
  }
  return r;
}
async function doLogin(e) {
  e.preventDefault();
  const t = document.getElementById("tokenInput").value.trim();
  if (!t) return false;
  try {
    const lr = await fetch("/api/auth/login", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: t }),
    });
    if (!lr.ok) {
      document.getElementById("loginErr").textContent = "トークンが一致しません。";
      return false;
    }
    webToken = t;
    sessionStorage.setItem("nine_web_token", t);
    authRequired = false;
    await apiFetch("/api/state");
    document.getElementById("loginGate").style.display = "none";
    document.getElementById("loginErr").textContent = "";
    connectWs();
    refreshState();
    loadSessions();
    loadFiles(".");
    loadMemories();
  } catch {
    document.getElementById("loginErr").textContent = "接続できませんでした。トークンとサーバーを確認してください。";
  }
  return false;
}
let lastMobileUrl = "";
async function openMobileModal() {
  document.getElementById("mobileModal").style.display = "flex";
  const body = document.getElementById("mobileModalBody");
  const qr = document.getElementById("mobileModalQr");
  body.textContent = "取得中...";
  qr.innerHTML = "";
  try {
    const info = await apiFetch("/api/mobile/info").then((r) => r.json());
    if (info.enabled) {
      lastMobileUrl = info.mobile_url;
      body.innerHTML = `<div style="text-align:left;line-height:1.5;">
        <div>同じ Wi-Fi 内のスマホカメラで下の QR を読み取ると自動ログインしてモバイル UI が開きます。</div>
        <div class="mono" style="margin-top:6px;word-break:break-all;color:var(--accent);">${info.mobile_url}</div>
        <div class="mono muted" style="margin-top:4px;">LAN IP: ${info.lan_ip}:${info.port} | トークン認証: 有効</div>
      </div>`;
      qr.innerHTML = info.qr_svg || "";
    } else {
      lastMobileUrl = `${location.origin}/m`;
      body.innerHTML = `<div>現在ローカル専用モードです。スマホから接続するには <code>NINE-Agent-Mobile.bat</code> または <code>--mobile-port 9196</code> 付きで起動してください。</div>`;
    }
  } catch (err) {
    body.textContent = `取得エラー: ${err.message}`;
  }
}
function closeMobileModal() {
  document.getElementById("mobileModal").style.display = "none";
}
async function copyMobileUrl() {
  if (!lastMobileUrl) return;
  try {
    await navigator.clipboard.writeText(lastMobileUrl);
    appendMsg("info", `スマホ接続 URL をコピーしました: ${lastMobileUrl}`);
  } catch {}
}
function toggleSide(which) {
  const el = document.querySelector(which === "left" ? ".left-pane" : ".right-pane");
  if (el) el.classList.toggle("open");
}

function connectWs() {
  const proto = location.protocol === "https:" ? "wss" : "ws";
  ws = new WebSocket(`${proto}://${location.host}/ws${webToken ? `?token=${encodeURIComponent(webToken)}` : ""}`);
  ws.onmessage = (e) => handleEvent(JSON.parse(e.data));
  ws.onclose = () => setTimeout(connectWs, 1500);
}

function appendMsg(cls, text) {
  const log = document.getElementById("chatLog");
  const d = document.createElement("div");
  d.className = `msg ${cls}`;
  d.textContent = text;
  log.appendChild(d);
  log.scrollTop = log.scrollHeight;
  return d;
}

function ensureAssistantBubble() {
  if (curAssistantDiv) return;
  const log = document.getElementById("chatLog");
  curAssistantDiv = document.createElement("div");
  curAssistantDiv.className = "msg assistant";
  const det = document.createElement("details");
  det.style.display = "none";
  det.innerHTML = `<summary class="muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt muted"></div>`;
  curReasonEl = det;
  curContentEl = document.createElement("div");
  curAssistantDiv.appendChild(det);
  curAssistantDiv.appendChild(curContentEl);
  log.appendChild(curAssistantDiv);
}

function renderDiffHtml(diff) {
  return diff.split("\n").map((l) => {
    const esc = l.replace(/&/g, "&amp;").replace(/</g, "&lt;");
    if (l.startsWith("+") && !l.startsWith("+++")) return `<div class="diff-add">${esc}</div>`;
    if (l.startsWith("-") && !l.startsWith("---")) return `<div class="diff-del">${esc}</div>`;
    if (l.startsWith("@@")) return `<div class="diff-hunk">${esc}</div>`;
    return `<div>${esc}</div>`;
  }).join("");
}

function handleEvent(ev) {
  const log = document.getElementById("chatLog");
  switch (ev.type) {
    case "turn_started":
      if (ev.session_id) activeSessionId = ev.session_id;
      curAssistantDiv = null;
      appendMsg("user", ev.user_input);
      document.getElementById("sendBtn").disabled = true;
      break;
    case "reasoning_delta":
      ensureAssistantBubble();
      curReasonEl.style.display = "block";
      curReasonEl.querySelector(".rtxt").textContent += ev.delta;
      log.scrollTop = log.scrollHeight;
      break;
    case "content_delta":
      ensureAssistantBubble();
      curContentEl.textContent += ev.delta;
      log.scrollTop = log.scrollHeight;
      break;
    case "tool_call_started": {
      curAssistantDiv = null;
      const card = document.createElement("div");
      card.className = "tool-card";
      card.id = `tc-${ev.call_id}`;
      card.innerHTML = `<div class="tool-head"><span>⚙ ${ev.name} [${ev.risk}]</span><span>実行中...</span></div>
        <div class="mono muted">${(ev.arguments || "").slice(0, 220)}</div>`;
      log.appendChild(card);
      log.scrollTop = log.scrollHeight;
      break;
    }
    case "approval_required":
      pendingReqId = ev.request_id;
      document.getElementById("approvalText").textContent =
        `承認要求 [${ev.risk}]: ${ev.tool_name} ${ev.arguments.slice(0, 140)}`;
      document.getElementById("approvalBanner").classList.add("show");
      break;
    case "tool_call_completed": {
      document.getElementById("approvalBanner").classList.remove("show");
      pendingReqId = null;
      const card = document.getElementById(`tc-${ev.call_id}`) || document.createElement("div");
      card.className = "tool-card";
      const badge = ev.output.ok ? "✅" : "❌";
      let html = `<div class="tool-head"><span>${badge} ${ev.name}</span><span>${ev.duration_ms} ms</span></div>`;
      html += `<pre class="tool-out">${(ev.output.content || "").replace(/&/g, "&amp;").replace(/</g, "&lt;").slice(0, 3000)}</pre>`;
      if (ev.output.diff) {
        html += `<div class="diff-box">${renderDiffHtml(ev.output.diff)}</div>`;
      }
      if (ev.output.artifact_path) {
        const fname = ev.output.artifact_path.split(/[\\/]/).pop();
        html += `<img class="shot-img" src="/api/artifacts/${encodeURIComponent(fname)}" alt="${fname}" />`;
      }
      card.innerHTML = html;
      if (!card.parentElement) log.appendChild(card);
      log.scrollTop = log.scrollHeight;
      break;
    }
    case "turn_completed": {
      curAssistantDiv = null;
      document.getElementById("sendBtn").disabled = false;
      if (ev.session_id) activeSessionId = ev.session_id;
      const t = ev.timings || {};
      const acc = t.draft_n > 0 ? ` | DFlash ${((t.draft_n_accepted / t.draft_n) * 100).toFixed(0)}%` : "";
      appendMsg("info", `完了 (${ev.steps} step | ${(t.predicted_per_second || 0).toFixed(1)} tok/s | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms${acc} | ctx ~${ev.estimated_context_tokens} tok)`);
      refreshState();
      loadMemories();
      break;
    }
    case "info":
      appendMsg("info", ev.message);
      refreshState();
      break;
    case "error":
      curAssistantDiv = null;
      document.getElementById("sendBtn").disabled = false;
      appendMsg("err", ev.message);
      break;
    case "telemetry_updated":
      renderTelemetry(ev.telemetry);
      break;
  }
}

function sendMessage() {
  const inp = document.getElementById("promptInput");
  const text = inp.value.trim();
  if (!text || !ws || ws.readyState !== 1) return;
  ws.send(JSON.stringify({ action: "send", text, session_id: activeSessionId }));
  inp.value = "";
}

function sendQuick(text) {
  document.getElementById("promptInput").value = text;
  sendMessage();
}

function sendApproval(decision) {
  if (!pendingReqId || !ws) return;
  ws.send(JSON.stringify({ action: "approve", request_id: pendingReqId, decision }));
  document.getElementById("approvalBanner").classList.remove("show");
  pendingReqId = null;
}

async function changeMode(mode) {
  await apiFetch("/api/mode", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ mode }) });
}

async function switchNineProfile() {
  const profile = document.getElementById("profileSel").value;
  appendMsg("info", `NINE-Core プロファイルを ${profile} へ切替中...`);
  const r = await apiFetch("/api/profile", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ profile }) }).then((x) => x.json());
  appendMsg(r.error ? "err" : "info", r.error ? `切替エラー: ${r.error}` : `NINE-Core プロファイル切替完了: ${profile}`);
  refreshState();
}

async function doUndo() {
  const r = await apiFetch("/api/undo", { method: "POST" }).then((x) => x.json());
  appendMsg(r.ok ? "info" : "err", r.message);
  refreshState();
}

async function doCompact() {
  const r = await apiFetch("/api/compact", { method: "POST" }).then((x) => x.json());
  appendMsg("info", r.message);
  refreshState();
}

function showLeft(tab, btn) {
  document.querySelectorAll(".ptab").forEach((b) => b.classList.remove("active"));
  document.querySelectorAll(".pane-body").forEach((p) => p.classList.remove("active"));
  btn.classList.add("active");
  document.getElementById(`left-${tab}`).classList.add("active");
  if (tab === "sessions") loadSessions();
  if (tab === "tools") loadTools();
}

async function loadFiles(dir) {
  const data = await apiFetch(`/api/files?path=${encodeURIComponent(dir)}`).then((r) => r.json());
  document.getElementById("curDir").textContent = data.dir || ".";
  const list = document.getElementById("fileList");
  list.innerHTML = (data.entries || []).map((e) =>
    `<div class="item mono" onclick="${e.is_dir ? `loadFiles('${e.path.replace(/\\/g, "\\\\")}')` : `previewFile('${e.path.replace(/\\/g, "\\\\")}')`}">${e.is_dir ? "📁" : "📄"} ${e.name}</div>`
  ).join("");
}

async function previewFile(path) {
  const data = await apiFetch(`/api/file?path=${encodeURIComponent(path)}`).then((r) => r.json());
  const box = document.getElementById("filePreview");
  box.style.display = "block";
  box.textContent = data.content || data.error || "";
}

function renderSessionList(data) {
  const list = document.getElementById("sessionList");
  if (!list) return;
  list.innerHTML = (data.sessions || []).map((s) => {
    const active = s.id === (data.active_session_id || activeSessionId);
    return `<div class="item ${active ? "active" : ""}" onclick="switchSession('${s.id}')">
      <div class="row-sm"><b>${active ? "● " : ""}${s.title || s.id}</b>
        <span><button class="btn xs bad" onclick="event.stopPropagation(); deleteSession('${s.id}')">×</button></span></div>
      <div class="mono muted">${s.id} • ${s.message_count} msgs</div>
    </div>`;
  }).join("") || `<div class="muted">セッション履歴なし</div>`;
}
async function loadSessions() {
  const data = await apiFetch("/api/sessions").then((r) => r.json());
  if (data.active_session_id) activeSessionId = data.active_session_id;
  renderSessionList(data);
  return data;
}
async function newSession() {
  const r = await apiFetch("/api/sessions", { method: "POST" }).then((x) => x.json());
  if (r.ok) {
    activeSessionId = r.session_id;
    document.getElementById("chatLog").innerHTML = "";
    appendMsg("info", `新しいセッションを開始しました (${r.session_id})`);
    await loadSessions();
    refreshState();
  }
}
async function switchSession(id) {
  if (sessionBusy || id === activeSessionId) return;
  sessionBusy = true;
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}/switch`, { method: "POST" }).then((x) => x.json());
  sessionBusy = false;
  if (r.ok) {
    activeSessionId = r.session_id;
    document.getElementById("chatLog").innerHTML = "";
    for (const m of (r.messages || [])) {
      if (m.role === "user" && m.content) appendMsg("user", m.content);
      else if (m.role === "assistant" && m.content) appendMsg("assistant", m.content);
    }
    await loadSessions();
    refreshState();
  }
}
async function deleteSession(id) {
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }).then((x) => x.json());
  if (r.ok) {
    if (id === activeSessionId) {
      activeSessionId = r.active_session_id;
      document.getElementById("chatLog").innerHTML = "";
    }
    await loadSessions();
    refreshState();
  }
}

async function resumeSession(id) { return switchSession(id); }

async function loadTools() {
  const data = await apiFetch("/api/tools").then((r) => r.json());
  document.getElementById("toolList").innerHTML = (data.tools || []).map((t) =>
    `<div class="item"><b class="mono">${t.function.name}</b><div class="muted">${t.function.description}</div></div>`
  ).join("");
}

async function loadMemories() {
  const q = document.getElementById("memSearch").value;
  const data = await apiFetch(`/api/memory?q=${encodeURIComponent(q)}`).then((r) => r.json());
  document.getElementById("memList").innerHTML = (data.memories || []).map((m) => `
    <div class="item">
      <div class="row-sm"><b>${m.pinned ? "📌 " : ""}${m.title}</b>
        <span>
          <button class="btn xs sec" onclick="togglePin(${m.id}, ${!m.pinned})">${m.pinned ? "解除" : "固定"}</button>
          <button class="btn xs bad" onclick="delMem(${m.id})">×</button>
        </span>
      </div>
      <div class="muted">${m.content}</div>
    </div>`).join("") || `<div class="muted">記憶なし</div>`;
}

async function addMemory() {
  const title = document.getElementById("memTitle").value.trim();
  const content = document.getElementById("memContent").value.trim();
  if (!title || !content) return;
  await apiFetch("/api/memory", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      title, content,
      category: document.getElementById("memCat").value,
      pinned: document.getElementById("memPin").checked,
    }),
  });
  document.getElementById("memTitle").value = "";
  document.getElementById("memContent").value = "";
  loadMemories();
}

async function togglePin(id, pinned) {
  await apiFetch(`/api/memory/${id}/pin`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ pinned }) });
  loadMemories();
}

async function delMem(id) {
  await apiFetch(`/api/memory/${id}`, { method: "DELETE" });
  loadMemories();
}

function renderTelemetry(t) {
  if (!t) return;
  const pill = document.getElementById("ncPill");
  const box = document.getElementById("telBox");
  if (t.connected) {
    pill.className = "pill ok";
    pill.textContent = `NINE-Core: ${t.profile} | ${t.rolling_decode_tps.toFixed(1)} t/s`;
    const df = t.use_dflash ? `ON n=${t.draft_n_max}${t.rolling_draft_acceptance != null ? ` (${(t.rolling_draft_acceptance*100).toFixed(0)}%)` : ""}` : "OFF";
    box.innerHTML = `Model: <b>${t.model_name}</b><br/>Split: ${t.split_mode} | DFlash-2: ${df}<br/>GPU0: ${(t.gpu0_vram_used_mib/1024).toFixed(1)}/${(t.gpu0_vram_total_mib/1024).toFixed(0)} GiB (${t.gpu0_util_pct.toFixed(0)}% ${t.gpu0_temp_c.toFixed(0)}°C)<br/>GPU1: ${(t.gpu1_vram_used_mib/1024).toFixed(1)}/${(t.gpu1_vram_total_mib/1024).toFixed(0)} GiB (${t.gpu1_util_pct.toFixed(0)}% ${t.gpu1_temp_c.toFixed(0)}°C)`;
  } else {
    pill.className = "pill muted";
    pill.textContent = "NINE-Core: オフライン";
    box.textContent = "NINE-Core (127.0.0.1:9191) 未接続 — 外部 OpenAI API または NINE-Core を起動してください";
  }
}

async function refreshState() {
  let st;
  try {
    st = await apiFetch("/api/state").then((r) => r.json());
  } catch {
    return;
  }
  document.getElementById("wsPath").textContent = `Workspace: ${st.workspace} | Ctx ~${st.estimated_context_tokens} tok | ${st.tool_count} tools`;
  if (st.session_id) activeSessionId = st.session_id;
  const titleEl = document.getElementById("activeSessionTitle");
  if (titleEl) titleEl.textContent = st.session_title || st.session_id || "-";
  const idEl = document.getElementById("activeSessionId");
  if (idEl) idEl.textContent = st.session_id || "-";
  const metaEl = document.getElementById("activeSessionMeta");
  if (metaEl) metaEl.textContent = `Ctx ~${st.estimated_context_tokens} tok`;
  document.getElementById("modeSel").value = st.approval_mode;
  renderTelemetry(st.telemetry);
  document.getElementById("cpList").innerHTML = (st.checkpoints || []).slice().reverse().map((c) =>
    `<div class="item mono">${c.timestamp} ${c.summary}</div>`
  ).join("") || `<div class="muted">編集チェックポイントなし</div>`;
}

document.getElementById("promptInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); sendMessage(); }
});

(async () => {
  try {
    await apiFetch("/api/state");
    connectWs();
    refreshState();
    loadSessions();
    loadFiles(".");
    loadMemories();
  } catch {
    // login gate shown by apiFetch
  }
})();
setInterval(() => { if (!authRequired) refreshState().catch(() => {}); }, 4000);
