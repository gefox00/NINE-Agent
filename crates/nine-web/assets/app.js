let ws = null;
let wsReconnectTimer = null;
let wsBackoffMs = 1000;
let lastSeq = 0;
let curAssistantDiv = null;
let curContentEl = null;
let curReasonEl = null;
let pendingReqId = null;
const allPendingApprovals = new Map();
const desktopSessionTitles = new Map();
let approvalSubmitting = false;
let webToken = sessionStorage.getItem("nine_web_token") || "";
let authRequired = false;
let activeSessionId = null;
let activeTurnId = null;
let activeTurnState = "idle";
let sessionBusy = false;
let initialLoaded = false;
const clientId = `desktop-${Math.random().toString(36).slice(2, 8)}`;

function escHtml(s) {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function escJsStr(s) {
  return String(s ?? "").replace(/\\/g, "\\\\").replace(/'/g, "\\'");
}

function authHeaders() {
  return webToken ? { Authorization: `Bearer ${webToken}` } : {};
}

async function apiFetch(url, opts = {}) {
  const r = await fetch(url, {
    credentials: "same-origin",
    ...opts,
    headers: { ...(opts.headers || {}), ...authHeaders() },
  });
  if (r.status === 401) {
    authRequired = true;
    document.getElementById("loginGate").style.display = "flex";
    document.getElementById("loginErr").textContent = "トークンを入力してください。";
    throw new Error("unauthorized");
  }
  return r;
}

function setWsStatus(online, label) {
  const el = document.getElementById("wsPill");
  if (!el) return;
  el.className = `pill ${online ? "ok" : "bad"}`;
  el.textContent = label || (online ? "WS: 接続済" : "WS: 再接続中");
}

function isTurnActive(state) {
  return ["queued", "running", "waiting_for_approval", "executing_tool", "compacting", "cancelling"].includes(state);
}

function updateTurnState(state, detail) {
  activeTurnState = state || "idle";
  const badge = document.getElementById("turnStateBadge");
  if (badge) {
    badge.textContent = detail ? `${activeTurnState} (${detail})` : activeTurnState;
    if (isTurnActive(activeTurnState)) badge.className = "pill warn";
    else if (activeTurnState === "failed" || activeTurnState === "interrupted") badge.className = "pill bad";
    else if (activeTurnState === "completed") badge.className = "pill ok";
    else badge.className = "pill muted";
  }
  const active = isTurnActive(activeTurnState);
  const sendBtn = document.getElementById("sendBtn");
  const cancelBtn = document.getElementById("cancelBtn");
  if (sendBtn) sendBtn.disabled = active;
  if (cancelBtn) {
    cancelBtn.style.display = active ? "inline-block" : "none";
    cancelBtn.disabled = activeTurnState === "cancelling";
  }
}

function showPersistBanner(msg) {
  const b = document.getElementById("persistBanner");
  const t = document.getElementById("persistText");
  if (t) t.textContent = msg;
  if (b) b.classList.add("show");
}

function hidePersistBanner() {
  const b = document.getElementById("persistBanner");
  if (b) b.classList.remove("show");
}

function normalizeDesktopApproval(raw) {
  const nowMs = Date.now();
  let rem = typeof raw.remaining_secs === "number" ? raw.remaining_secs : null;
  if (rem === null && raw.expires_at) {
    const expMs = Date.parse(raw.expires_at);
    if (!Number.isNaN(expMs)) rem = Math.max(0, Math.round((expMs - nowMs) / 1000));
  }
  if (rem === null) rem = 300;
  const sid = raw.session_id || "";
  return {
    request_id: raw.request_id,
    session_id: sid,
    session_title: raw.session_title || desktopSessionTitles.get(sid) || sid || "-",
    tool_name: raw.tool_name || "tool",
    arguments: raw.arguments || "",
    risk: raw.risk || "system_action",
    side_effect: raw.side_effect || "",
    reason: raw.reason || "",
    local_deadline_ms: nowMs + rem * 1000,
  };
}

function desktopFormatCountdown(ms) {
  const secs = Math.max(0, Math.ceil((ms - Date.now()) / 1000));
  return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
}

function renderDesktopApprovals() {
  const list = Array.from(allPendingApprovals.values());
  const hdrPill = document.getElementById("desktopApprPill");
  if (hdrPill) {
    if (list.length > 0) {
      hdrPill.style.display = "inline-flex";
      hdrPill.textContent = `⚠ 承認待ち ${list.length}件（スマホ可）`;
    } else {
      hdrPill.style.display = "none";
    }
  }
  const banner = document.getElementById("approvalBanner");
  if (!banner) return;
  if (list.length === 0) {
    banner.classList.remove("show");
    pendingReqId = null;
    return;
  }
  // Prefer approval belonging to activeSessionId, otherwise show oldest global approval
  const req = list.find((a) => a.session_id === activeSessionId) || list[0];
  pendingReqId = req.request_id;
  const se = req.side_effect ? ` / ${req.side_effect}` : "";
  const isOther = req.session_id && activeSessionId && req.session_id !== activeSessionId;
  const sessTag = isOther ? ` [別セッション: ${req.session_title}]` : "";
  const extra = list.length > 1 ? ` (+他${list.length - 1}件)` : "";
  document.getElementById("approvalText").textContent =
    `⚠ 承認要求 [${req.risk}${se}]: ${req.tool_name}${sessTag}${extra}`;
  const metaEl = document.getElementById("approvalMeta");
  if (metaEl) {
    metaEl.textContent = `残り ${desktopFormatCountdown(req.local_deadline_ms)} • スマホからも承認可`;
  }
  const prevEl = document.getElementById("approvalPreview");
  if (prevEl) {
    let previewText = req.arguments || "";
    try {
      const parsed = JSON.parse(previewText);
      if (parsed && (parsed.command || parsed.cmd)) {
        previewText = `$ ${parsed.command || parsed.cmd}`;
      } else {
        previewText = JSON.stringify(parsed, null, 2);
      }
    } catch {}
    if (previewText) {
      prevEl.textContent = previewText.slice(0, 600);
      prevEl.style.display = "block";
    } else {
      prevEl.style.display = "none";
    }
  }
  ["btnApprOnce", "btnApprAlways", "btnApprDeny"].forEach((id) => {
    const b = document.getElementById(id);
    if (b) b.disabled = approvalSubmitting;
  });
  banner.classList.add("show");
}

function focusPendingApproval() {
  const list = Array.from(allPendingApprovals.values());
  if (list.length === 0) return;
  const req = list[0];
  if (req.session_id && req.session_id !== activeSessionId) {
    switchSession(req.session_id).catch(() => {});
  }
  renderDesktopApprovals();
}

function applyPendingApprovals(pending) {
  if (!Array.isArray(pending)) return;
  const keep = new Set();
  for (const raw of pending) {
    if (!raw || !raw.request_id) continue;
    keep.add(raw.request_id);
    allPendingApprovals.set(raw.request_id, normalizeDesktopApproval(raw));
  }
  for (const id of Array.from(allPendingApprovals.keys())) {
    if (!keep.has(id)) allPendingApprovals.delete(id);
  }
  renderDesktopApprovals();
}

async function syncDesktopApprovals() {
  if (authRequired) return;
  try {
    const r = await apiFetch("/api/approvals").then((x) => x.json());
    applyPendingApprovals(r.approvals || []);
  } catch {}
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
    await bootDesktop();
    document.getElementById("loginGate").style.display = "none";
    document.getElementById("loginErr").textContent = "";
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
        <div class="mono" style="margin-top:6px;word-break:break-all;color:var(--accent);">${escHtml(info.mobile_url)}</div>
        <div class="mono muted" style="margin-top:4px;">LAN IP: ${escHtml(info.lan_ip)}:${escHtml(info.port)} | トークン認証: 有効</div>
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
  if (wsReconnectTimer) {
    clearTimeout(wsReconnectTimer);
    wsReconnectTimer = null;
  }
  if (ws && (ws.readyState === 0 || ws.readyState === 1)) return;
  const proto = location.protocol === "https:" ? "wss" : "ws";
  const params = new URLSearchParams();
  if (webToken) params.set("token", webToken);
  if (lastSeq > 0) params.set("last_seq", String(lastSeq));
  if (activeSessionId) params.set("session_id", activeSessionId);
  const qs = params.toString();
  ws = new WebSocket(`${proto}://${location.host}/ws${qs ? `?${qs}` : ""}`);
  ws.onopen = () => {
    wsBackoffMs = 1000;
    setWsStatus(true, "WS: 接続済");
    syncDesktopApprovals().catch(() => {});
  };
  ws.onmessage = (e) => {
    try {
      handleEvent(JSON.parse(e.data));
    } catch {}
  };
  ws.onclose = () => {
    setWsStatus(false, "WS: 再接続中");
    if (!authRequired) {
      const wait = wsBackoffMs;
      wsBackoffMs = Math.min(wsBackoffMs * 2, 15000);
      wsReconnectTimer = setTimeout(connectWs, wait);
    }
  };
  ws.onerror = () => setWsStatus(false, "WS: エラー");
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
  return String(diff || "").split("\n").map((l) => {
    const esc = escHtml(l);
    if (l.startsWith("+") && !l.startsWith("+++")) return `<div class="diff-add">${esc}</div>`;
    if (l.startsWith("-") && !l.startsWith("---")) return `<div class="diff-del">${esc}</div>`;
    if (l.startsWith("@@")) return `<div class="diff-hunk">${esc}</div>`;
    return `<div>${esc}</div>`;
  }).join("");
}

function renderMessageHistory(messages) {
  const log = document.getElementById("chatLog");
  log.innerHTML = "";
  curAssistantDiv = null;
  curContentEl = null;
  curReasonEl = null;
  if (!Array.isArray(messages) || messages.length === 0) {
    const sys = document.createElement("div");
    sys.className = "sys-msg";
    sys.textContent = "NINE-Agent v0.2.0 準備完了。指示を入力してください。";
    log.appendChild(sys);
    return;
  }
  for (const m of messages) {
    if (m.role === "user" && m.content) {
      appendMsg("user", m.content);
    } else if (m.role === "assistant") {
      if (m.reasoning_content || m.content) {
        const div = document.createElement("div");
        div.className = "msg assistant";
        if (m.reasoning_content) {
          const det = document.createElement("details");
          det.innerHTML = `<summary class="muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt muted">${escHtml(m.reasoning_content)}</div>`;
          div.appendChild(det);
        }
        if (m.content) {
          const body = document.createElement("div");
          body.textContent = m.content;
          div.appendChild(body);
        }
        log.appendChild(div);
      }
      if (Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
        for (const tc of m.tool_calls) {
          const card = document.createElement("div");
          card.className = "tool-card";
          const fn = (tc.function && tc.function.name) || "tool";
          const args = (tc.function && tc.function.arguments) || "";
          card.innerHTML = `<div class="tool-head"><span>⚙ ${escHtml(fn)}</span><span>呼び出し履歴</span></div>
            <div class="mono muted">${escHtml(args.slice(0, 220))}</div>`;
          log.appendChild(card);
        }
      }
    } else if (m.role === "tool" && m.content) {
      const card = document.createElement("div");
      card.className = "tool-card";
      card.innerHTML = `<div class="tool-head"><span>📦 ${escHtml(m.name || "tool")}</span><span>結果</span></div>
        <details><summary class="muted" style="cursor:pointer;">出力を表示</summary><pre class="tool-out">${escHtml(m.content.slice(0, 3000))}</pre></details>`;
      log.appendChild(card);
    } else if (m.role === "system" && m.content) {
      appendMsg("info", m.content);
    }
  }
  log.scrollTop = log.scrollHeight;
}

function handleEvent(ev) {
  if (!ev || typeof ev !== "object") return;

  // Monotonic sequence deduplication
  if (typeof ev.seq === "number" && ev.seq > 0) {
    if (ev.type !== "resync_required" && ev.seq <= lastSeq) {
      return;
    }
    if (ev.seq > lastSeq) lastSeq = ev.seq;
  }

  // Global (non-session) events
  if (ev.type === "telemetry_updated") {
    renderTelemetry(ev.telemetry);
    return;
  }
  if (ev.type === "resync_required") {
    if (typeof ev.latest_seq === "number" && ev.latest_seq > lastSeq) {
      lastSeq = ev.latest_seq;
    }
    appendMsg("info", `イベント再同期を実行中... (${ev.reason || "lag"})`);
    if (activeSessionId) {
      reloadSessionSnapshot(activeSessionId, true).catch(() => {});
    }
    return;
  }
  if (ev.type === "session_updated") {
    loadSessions().catch(() => {});
    return;
  }

  // Persistence failures ALWAYS alert the user, even if another session hit it
  if (ev.type === "persistence_failed") {
    const sidTag = ev.session_id ? ` [${ev.session_id}]` : "";
    const retryHint = ev.retryable ? "（一時的エラー・再試行可）" : "（要確認）";
    const msg = `⚠ 保存失敗${sidTag} (${ev.operation}): ${ev.message} ${retryHint}`;
    showPersistBanner(msg);
    if (!ev.session_id || !activeSessionId || ev.session_id === activeSessionId) {
      appendMsg("err", msg);
    }
    loadSessions().catch(() => {});
    return;
  }

  // Global cross-device approval events (always processed so PC & smartphone stay in instant sync!)
  if (ev.type === "approval_required") {
    allPendingApprovals.set(ev.request_id, normalizeDesktopApproval(ev));
    renderDesktopApprovals();
    if (ev.session_id && activeSessionId && ev.session_id === activeSessionId) {
      updateTurnState("waiting_for_approval");
    }
    loadSessions().catch(() => {});
    return;
  }
  if (ev.type === "approval_resolved") {
    const prev = allPendingApprovals.get(ev.request_id);
    allPendingApprovals.delete(ev.request_id);
    renderDesktopApprovals();
    const resolvedByOther = prev && (!ev.reason || !ev.reason.includes(clientId));
    if (resolvedByOther && (!ev.session_id || !activeSessionId || ev.session_id === activeSessionId)) {
      const fromMobile = ev.reason && ev.reason.includes("mobile-");
      const actor = fromMobile ? "📱 スマホで" : (ev.reason ? `(${ev.reason}) ` : "");
      const decJa = ev.decision === "deny" ? "拒否" : ev.decision === "approve_always_for_tool" ? "常時許可" : "1回許可";
      appendMsg("info", `${actor}${decJa}されました: ${prev.tool_name}`);
    }
    loadSessions().catch(() => {});
    return;
  }

  // Strict session isolation: never mix another session's stream into the viewed chat!
  if (ev.session_id && activeSessionId && ev.session_id !== activeSessionId) {
    if (["turn_started", "turn_completed", "turn_cancelled", "turn_state_changed"].includes(ev.type)) {
      loadSessions().catch(() => {});
    }
    return;
  }

  const log = document.getElementById("chatLog");
  switch (ev.type) {
    case "turn_started":
      if (ev.session_id && !activeSessionId) activeSessionId = ev.session_id;
      activeTurnId = ev.turn_id || null;
      curAssistantDiv = null;
      appendMsg("user", ev.user_input);
      updateTurnState("running");
      break;
    case "turn_state_changed":
      if (ev.turn_id) activeTurnId = ev.turn_id;
      updateTurnState(ev.state, ev.detail);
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
      card.innerHTML = `<div class="tool-head"><span>⚙ ${escHtml(ev.name)} [${escHtml(ev.risk)}]</span><span>実行中...</span></div>
        <div class="mono muted">${escHtml((ev.arguments || "").slice(0, 220))}</div>`;
      log.appendChild(card);
      log.scrollTop = log.scrollHeight;
      break;
    }
    case "tool_call_completed": {
      const card = document.getElementById(`tc-${ev.call_id}`) || document.createElement("div");
      card.className = "tool-card";
      const badge = ev.output && ev.output.ok ? "✅" : "❌";
      let html = `<div class="tool-head"><span>${badge} ${escHtml(ev.name)}</span><span>${escHtml(ev.duration_ms)} ms</span></div>`;
      html += `<pre class="tool-out">${escHtml(((ev.output && ev.output.content) || "").slice(0, 3000))}</pre>`;
      if (ev.output && ev.output.diff) {
        html += `<div class="diff-box">${renderDiffHtml(ev.output.diff)}</div>`;
      }
      if (ev.output && ev.output.artifact_path) {
        const fname = ev.output.artifact_path.split(/[\\/]/).pop();
        html += `<img class="shot-img" src="/api/artifacts/${encodeURIComponent(fname)}" alt="${escHtml(fname)}" />`;
      }
      card.innerHTML = html;
      if (!card.parentElement) log.appendChild(card);
      log.scrollTop = log.scrollHeight;
      break;
    }
    case "turn_completed": {
      curAssistantDiv = null;
      activeTurnId = null;
      updateTurnState("completed");
      const t = ev.timings || {};
      const acc = t.draft_n > 0 ? ` | DFlash ${((t.draft_n_accepted / t.draft_n) * 100).toFixed(0)}%` : "";
      appendMsg("info", `完了 (${ev.steps} step | ${(t.predicted_per_second || 0).toFixed(1)} tok/s | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms${acc} | ctx ~${ev.estimated_context_tokens} tok)`);
      refreshState().catch(() => {});
      loadMemories().catch(() => {});
      loadSessions().catch(() => {});
      break;
    }
    case "turn_cancelled":
      curAssistantDiv = null;
      activeTurnId = null;
      updateTurnState("cancelled");
      appendMsg("info", `⏹ ターン中断: ${ev.reason || "cancelled"}`);
      refreshState().catch(() => {});
      loadSessions().catch(() => {});
      break;
    case "info":
      appendMsg("info", ev.message);
      refreshState().catch(() => {});
      break;
    case "error":
      curAssistantDiv = null;
      activeTurnId = null;
      updateTurnState("failed");
      appendMsg("err", ev.message);
      break;
  }
}

function sendMessage() {
  const inp = document.getElementById("promptInput");
  const text = inp.value.trim();
  if (!text) return;
  if (!ws || ws.readyState !== 1) {
    appendMsg("err", "WebSocket 再接続中です。数秒後にもう一度お試しください。");
    connectWs();
    return;
  }
  const execSel = document.getElementById("execModeSel");
  ws.send(JSON.stringify({
    action: "send",
    text,
    session_id: activeSessionId,
    client_id: clientId,
    execution_mode: execSel ? execSel.value : undefined,
  }));
  inp.value = "";
}

async function cancelTurn() {
  if (!activeSessionId) return;
  updateTurnState("cancelling");
  if (ws && ws.readyState === 1) {
    ws.send(JSON.stringify({
      action: "cancel",
      session_id: activeSessionId,
      turn_id: activeTurnId,
    }));
  } else {
    await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/cancel`, { method: "POST" }).catch(() => {});
  }
}

function sendQuick(text) {
  document.getElementById("promptInput").value = text;
  sendMessage();
}

async function sendApproval(decision) {
  if (!pendingReqId || approvalSubmitting) return;
  const reqId = pendingReqId;
  approvalSubmitting = true;
  renderDesktopApprovals();
  try {
    const r = await apiFetch(`/api/approvals/${encodeURIComponent(reqId)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ decision, client_id: clientId }),
    });
    if (r.ok || r.status === 409) {
      allPendingApprovals.delete(reqId);
      if (r.status === 409) {
        appendMsg("info", "この承認要求はすでにスマホまたは別端末で処理済みです。");
      }
    } else if (ws && ws.readyState === 1) {
      ws.send(JSON.stringify({ action: "approve", request_id: reqId, decision, client_id: clientId }));
      allPendingApprovals.delete(reqId);
    }
  } catch {
    if (ws && ws.readyState === 1) {
      ws.send(JSON.stringify({ action: "approve", request_id: reqId, decision, client_id: clientId }));
      allPendingApprovals.delete(reqId);
    }
  } finally {
    approvalSubmitting = false;
    renderDesktopApprovals();
  }
}

async function changeMode(mode) {
  await apiFetch("/api/mode", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ mode }),
  });
}

async function changeExecMode(mode) {
  const r = await apiFetch("/api/mode/execution", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ mode }),
  }).then((x) => x.json());
  if (!r.error) {
    appendMsg("info", `実行モードを ${r.execution_mode} に変更しました`);
  }
}

async function switchNineProfile() {
  const profile = document.getElementById("profileSel").value;
  appendMsg("info", `NINE-Core プロファイルを ${profile} へ切替中...`);
  const r = await apiFetch("/api/profile", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ profile }),
  }).then((x) => x.json());
  appendMsg(r.error ? "err" : "info", r.error ? `切替エラー: ${r.error}` : `NINE-Core プロファイル切替完了: ${profile}`);
  refreshState();
}

async function doUndo() {
  const r = await apiFetch("/api/undo", { method: "POST" }).then((x) => x.json());
  appendMsg(r.ok ? "info" : "err", r.message);
  refreshState();
}

async function doCompact() {
  const url = activeSessionId
    ? `/api/sessions/${encodeURIComponent(activeSessionId)}/compact`
    : "/api/compact";
  const r = await apiFetch(url, { method: "POST" }).then((x) => x.json());
  appendMsg(r.ok ? "info" : "err", r.message);
  if (r.ok && activeSessionId) {
    await reloadSessionSnapshot(activeSessionId, true);
  }
  refreshState();
}

function showLeft(tab, btn) {
  document.querySelectorAll(".ptab").forEach((b) => b.classList.remove("active"));
  document.querySelectorAll(".pane-body").forEach((p) => p.classList.remove("active"));
  if (btn) btn.classList.add("active");
  document.getElementById(`left-${tab}`).classList.add("active");
  if (tab === "sessions") loadSessions();
  if (tab === "tools") loadTools();
}

async function loadFiles(dir) {
  const data = await apiFetch(`/api/files?path=${encodeURIComponent(dir)}`).then((r) => r.json());
  document.getElementById("curDir").textContent = data.dir || ".";
  const list = document.getElementById("fileList");
  list.innerHTML = (data.entries || []).map((e) => {
    const safePath = escJsStr(e.path);
    const fn = e.is_dir ? `loadFiles('${safePath}')` : `previewFile('${safePath}')`;
    return `<div class="item mono" onclick="${fn}">${e.is_dir ? "📁" : "📄"} ${escHtml(e.name)}</div>`;
  }).join("");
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
  const selected = activeSessionId || data.active;
  for (const s of (data.sessions || [])) {
    desktopSessionTitles.set(s.id, s.title || s.id);
  }
  list.innerHTML = (data.sessions || []).map((s) => {
    const active = s.id === selected;
    const safeId = escJsStr(s.id);
    const hasAppr = Array.from(allPendingApprovals.values()).some((a) => a.session_id === s.id);
    const flags = [
      hasAppr ? "⚠承認待ち" : "",
      isTurnActive(s.turn_state) ? "⏳" : "",
      s.unsaved ? "⚠未保存" : "",
    ].filter(Boolean).join(" ");
    return `<div class="item ${active ? "active" : ""}" onclick="switchSession('${safeId}')">
      <div class="row-sm"><b>${active ? "● " : ""}${escHtml(s.title || s.id)}</b>
        <span><button class="btn xs bad" onclick="event.stopPropagation(); deleteSession('${safeId}')">×</button></span></div>
      <div class="mono muted">${escHtml(s.id)} • ${escHtml(s.message_count)} msgs ${escHtml(flags)}</div>
    </div>`;
  }).join("") || `<div class="muted">セッション履歴なし</div>`;
}

async function loadSessions() {
  const data = await apiFetch("/api/sessions").then((r) => r.json());
  if (!activeSessionId && data.active) activeSessionId = data.active;
  renderSessionList(data);
  return data;
}

async function newSession() {
  const r = await apiFetch("/api/sessions", { method: "POST" }).then((x) => x.json());
  if (r.ok) {
    activeSessionId = r.session_id;
    activeTurnId = null;
    updateTurnState("idle");
    hidePersistBanner();
    document.getElementById("chatLog").innerHTML = "";
    appendMsg("info", `新しいセッションを開始しました (${r.session_id})`);
    await loadSessions();
    refreshState();
  }
}

async function reloadSessionSnapshot(id, renderMessages) {
  if (!id) return false;
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}`).then((x) => x.json());
  if (!r.ok) return false;
  activeSessionId = r.session_id;
  if (typeof r.latest_seq === "number" && r.latest_seq > lastSeq) {
    lastSeq = r.latest_seq;
  }
  const titleEl = document.getElementById("activeSessionTitle");
  if (titleEl) titleEl.textContent = r.title || r.session_id;
  const idEl = document.getElementById("activeSessionId");
  if (idEl) idEl.textContent = r.session_id;
  updateTurnState(r.turn_state || "idle");
  if (r.unsaved) {
    showPersistBanner(`⚠ セッション ${r.session_id} に未保存データがあります。ストレージ状態を確認してください。`);
  } else {
    hidePersistBanner();
  }
  if (renderMessages) {
    renderMessageHistory(r.messages || []);
  }
  await syncDesktopApprovals();
  return true;
}

async function switchSession(id) {
  if (sessionBusy || !id || id === activeSessionId) return;
  sessionBusy = true;
  try {
    const ok = await reloadSessionSnapshot(id, true);
    if (ok) {
      await loadSessions();
      await refreshState();
    }
  } finally {
    sessionBusy = false;
  }
}

async function deleteSession(id) {
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }).then((x) => x.json());
  if (r.ok) {
    if (id === activeSessionId) {
      activeSessionId = r.active || null;
      if (activeSessionId) {
        await reloadSessionSnapshot(activeSessionId, true);
      } else {
        document.getElementById("chatLog").innerHTML = "";
      }
    }
    await loadSessions();
    refreshState();
  }
}

async function loadTools() {
  const data = await apiFetch("/api/tools").then((r) => r.json());
  document.getElementById("toolList").innerHTML = (data.tools || []).map((t) =>
    `<div class="item"><b class="mono">${escHtml(t.function.name)}</b><div class="muted">${escHtml(t.function.description)}</div></div>`
  ).join("");
}

async function loadMemories() {
  const q = document.getElementById("memSearch").value;
  const data = await apiFetch(`/api/memory?q=${encodeURIComponent(q)}`).then((r) => r.json());
  document.getElementById("memList").innerHTML = (data.memories || []).map((m) => `
    <div class="item">
      <div class="row-sm"><b>${m.pinned ? "📌 " : ""}${escHtml(m.title)}</b>
        <span>
          <button class="btn xs sec" onclick="togglePin(${Number(m.id)}, ${!m.pinned})">${m.pinned ? "解除" : "固定"}</button>
          <button class="btn xs bad" onclick="delMem(${Number(m.id)})">×</button>
        </span>
      </div>
      <div class="muted">${escHtml(m.content)}</div>
    </div>`).join("") || `<div class="muted">記憶なし</div>`;
}

async function addMemory() {
  const title = document.getElementById("memTitle").value.trim();
  const content = document.getElementById("memContent").value.trim();
  if (!title || !content) return;
  const res = await apiFetch("/api/memory", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      title,
      content,
      category: document.getElementById("memCat").value,
      pinned: document.getElementById("memPin").checked,
    }),
  }).then((x) => x.json());
  if (!res.ok) {
    showPersistBanner(`⚠ 記憶の保存に失敗しました: ${res.error || "unknown"}`);
    return;
  }
  document.getElementById("memTitle").value = "";
  document.getElementById("memContent").value = "";
  loadMemories();
}

async function togglePin(id, pinned) {
  await apiFetch(`/api/memory/${id}/pin`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ pinned }),
  });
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
    pill.textContent = `NINE-Core: ${t.profile} | ${Number(t.rolling_decode_tps || 0).toFixed(1)} t/s`;
    const df = t.use_dflash
      ? `ON n=${escHtml(t.draft_n_max)}${t.rolling_draft_acceptance != null ? ` (${(t.rolling_draft_acceptance * 100).toFixed(0)}%)` : ""}`
      : "OFF";
    box.innerHTML = `Model: <b>${escHtml(t.model_name)}</b><br/>Split: ${escHtml(t.split_mode)} | DFlash-2: ${df}<br/>GPU0: ${(t.gpu0_vram_used_mib / 1024).toFixed(1)}/${(t.gpu0_vram_total_mib / 1024).toFixed(0)} GiB (${t.gpu0_util_pct.toFixed(0)}% ${t.gpu0_temp_c.toFixed(0)}°C)<br/>GPU1: ${(t.gpu1_vram_used_mib / 1024).toFixed(1)}/${(t.gpu1_vram_total_mib / 1024).toFixed(0)} GiB (${t.gpu1_util_pct.toFixed(0)}% ${t.gpu1_temp_c.toFixed(0)}°C)`;
    const profSel = document.getElementById("profileSel");
    if (profSel && t.profile) {
      const opt = Array.from(profSel.options).find((o) => o.value === t.profile);
      if (opt) profSel.value = t.profile;
    }
  } else {
    pill.className = "pill muted";
    pill.textContent = "NINE-Core: オフライン";
    box.textContent = "NINE-Core (127.0.0.1:9191) 未接続 — 外部 OpenAI API または NINE-Core を起動してください";
  }
}

async function refreshState() {
  let st;
  try {
    const q = activeSessionId ? `?session_id=${encodeURIComponent(activeSessionId)}` : "";
    st = await apiFetch(`/api/state${q}`).then((r) => r.json());
  } catch {
    return;
  }
  const usagePct = st.budget ? ` (${Math.round((st.budget.usage_ratio || 0) * 100)}%)` : "";
  document.getElementById("wsPath").textContent =
    `Workspace: ${st.workspace} | Ctx ~${st.estimated_context_tokens} tok${usagePct} | ${st.tool_count} tools`;
  if (!activeSessionId && st.session_id) activeSessionId = st.session_id;
  if (typeof st.latest_seq === "number" && !initialLoaded) {
    lastSeq = Math.max(lastSeq, st.latest_seq);
  }
  const titleEl = document.getElementById("activeSessionTitle");
  if (titleEl) titleEl.textContent = st.session_title || st.session_id || "-";
  const idEl = document.getElementById("activeSessionId");
  if (idEl) idEl.textContent = st.session_id || "-";
  const metaEl = document.getElementById("activeSessionMeta");
  if (metaEl) metaEl.textContent = `Ctx ~${st.estimated_context_tokens} tok${usagePct}`;
  updateTurnState(st.turn_state || "idle");
  if (Array.isArray(st.sessions)) {
    for (const s of st.sessions) {
      desktopSessionTitles.set(s.id, s.title || s.id);
    }
  }
  if (st.unsaved) {
    showPersistBanner(`⚠ セッション ${st.session_id} に未保存変更があります。`);
  }
  applyPendingApprovals(st.all_pending_approvals || st.pending_approvals || []);
  const modeSel = document.getElementById("modeSel");
  if (modeSel && st.approval_mode) modeSel.value = st.approval_mode;
  const execSel = document.getElementById("execModeSel");
  if (execSel && st.execution_mode) execSel.value = st.execution_mode;
  renderTelemetry(st.telemetry);
  document.getElementById("cpList").innerHTML = (st.checkpoints || []).slice().reverse().map((c) =>
    `<div class="item mono">${escHtml(c.timestamp)} ${escHtml(c.summary)}</div>`
  ).join("") || `<div class="muted">編集チェックポイントなし</div>`;

  if (!initialLoaded) {
    initialLoaded = true;
    if (Array.isArray(st.messages) && st.messages.length > 0) {
      renderMessageHistory(st.messages);
    }
    if (Array.isArray(st.recovered_interrupted) && st.recovered_interrupted.length > 0) {
      appendMsg("info", `前回の異常終了から ${st.recovered_interrupted.length} 件の中断タスクを安全に検出しました（副作用のあるツールは自動再実行していません）。`);
    }
  }
}

document.getElementById("promptInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    sendMessage();
  }
});

async function bootDesktop() {
  await refreshState();
  connectWs();
  loadSessions().catch(() => {});
  loadFiles(".").catch(() => {});
  loadMemories().catch(() => {});
}

bootDesktop().catch(() => {
  // login gate shown by apiFetch on 401
});
setInterval(() => { if (!authRequired) refreshState().catch(() => {}); }, 4000);
setInterval(() => { if (allPendingApprovals.size > 0) renderDesktopApprovals(); }, 1000);
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible" && !authRequired) {
    syncDesktopApprovals().catch(() => {});
  }
});
