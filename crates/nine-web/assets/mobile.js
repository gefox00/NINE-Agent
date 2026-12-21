let ws = null;
let wsReconnectTimer = null;
let wsBackoffMs = 1200;
let lastSeq = 0;
let curAssistant = null;
let curContent = null;
let curReason = null;
let pendingReqId = null;
let authRequired = false;
let currentDir = ".";
let initialReplayed = false;
let activeSessionId = null;
let activeTurnId = null;
let activeTurnState = "idle";
let sessionBusy = false;
let speechRec = null;
const clientId = `mobile-${Math.random().toString(36).slice(2, 8)}`;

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

function isTurnActive(state) {
  return ["queued", "running", "waiting_for_approval", "executing_tool", "compacting", "cancelling"].includes(state);
}

function mUpdateTurnState(state, detail) {
  activeTurnState = state || "idle";
  const pill = document.getElementById("mTurnState");
  if (pill) {
    pill.textContent = detail ? `${activeTurnState}` : activeTurnState;
    pill.className = isTurnActive(activeTurnState)
      ? "m-pill ok"
      : "m-pill";
  }
  const active = isTurnActive(activeTurnState);
  const sendBtn = document.getElementById("mSendBtn");
  const cancelBtn = document.getElementById("mCancelBtn");
  if (sendBtn) sendBtn.disabled = active;
  if (cancelBtn) {
    cancelBtn.style.display = active ? "inline-block" : "none";
    cancelBtn.disabled = activeTurnState === "cancelling";
  }
}

function mShowPersistBanner(msg) {
  const b = document.getElementById("mPersistBanner");
  const t = document.getElementById("mPersistText");
  if (t) t.textContent = msg;
  if (b) b.style.display = "flex";
}

function mHidePersistBanner() {
  const b = document.getElementById("mPersistBanner");
  if (b) b.style.display = "none";
}

function mApplyPendingApprovals(pending) {
  const sheet = document.getElementById("mApprovalSheet");
  if (!Array.isArray(pending) || pending.length === 0) {
    sheet.style.display = "none";
    pendingReqId = null;
    return;
  }
  const req = pending[0];
  pendingReqId = req.request_id;
  document.getElementById("mApprovalText").textContent =
    `[${req.risk}${req.side_effect ? ` / ${req.side_effect}` : ""}] ${req.tool_name} ${(req.arguments || "").slice(0, 220)}`;
  sheet.style.display = "block";
}

async function mFetch(url, opts = {}) {
  const r = await fetch(url, { credentials: "same-origin", ...opts });
  if (r.status === 401) {
    authRequired = true;
    document.getElementById("mLoginGate").style.display = "flex";
    throw new Error("unauthorized");
  }
  return r;
}

async function mLogin(e) {
  e.preventDefault();
  const token = document.getElementById("mTokenInput").value.trim();
  const errEl = document.getElementById("mLoginErr");
  if (!token) return false;
  errEl.textContent = "";
  try {
    const r = await fetch("/api/auth/login", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token }),
    });
    if (!r.ok) {
      errEl.textContent = "トークンが一致しません。";
      return false;
    }
    authRequired = false;
    document.getElementById("mLoginGate").style.display = "none";
    document.getElementById("mTokenInput").value = "";
    await bootMobile();
  } catch {
    errEl.textContent = "サーバーに接続できません。同じ Wi-Fi か確認してください。";
  }
  return false;
}

async function mLogout() {
  await fetch("/api/auth/logout", { method: "POST", credentials: "same-origin" }).catch(() => {});
  if (ws) { try { ws.close(); } catch {} }
  location.reload();
}

function setWsDot(online) {
  const d = document.getElementById("mWsDot");
  if (d) d.className = `m-dot ${online ? "on" : "off"}`;
}

function connectWs() {
  if (wsReconnectTimer) {
    clearTimeout(wsReconnectTimer);
    wsReconnectTimer = null;
  }
  if (ws && (ws.readyState === 0 || ws.readyState === 1)) return;
  const proto = location.protocol === "https:" ? "wss" : "ws";
  const params = new URLSearchParams();
  if (lastSeq > 0) params.set("last_seq", String(lastSeq));
  if (activeSessionId) params.set("session_id", activeSessionId);
  const qs = params.toString();
  ws = new WebSocket(`${proto}://${location.host}/ws${qs ? `?${qs}` : ""}`);
  ws.onopen = () => {
    wsBackoffMs = 1200;
    setWsDot(true);
  };
  ws.onmessage = (e) => {
    try { handleEvent(JSON.parse(e.data)); } catch {}
  };
  ws.onclose = () => {
    setWsDot(false);
    if (!authRequired) {
      const wait = wsBackoffMs;
      wsBackoffMs = Math.min(wsBackoffMs * 2, 15000);
      wsReconnectTimer = setTimeout(connectWs, wait);
    }
  };
  ws.onerror = () => setWsDot(false);
}

function renderDiffHtml(diff) {
  return String(diff || "").split("\n").map((l) => {
    const e = escHtml(l);
    if (l.startsWith("+") && !l.startsWith("+++")) return `<div class="diff-add">${e}</div>`;
    if (l.startsWith("-") && !l.startsWith("---")) return `<div class="diff-del">${e}</div>`;
    if (l.startsWith("@@")) return `<div class="diff-hunk">${e}</div>`;
    return `<div>${e}</div>`;
  }).join("");
}

function scrollChat() {
  const log = document.getElementById("mChatLog");
  if (log) log.scrollTop = log.scrollHeight;
}

function appendMsg(cls, text) {
  const log = document.getElementById("mChatLog");
  const d = document.createElement("div");
  d.className = `m-msg ${cls}`;
  d.textContent = text;
  log.appendChild(d);
  scrollChat();
  return d;
}

function ensureAssistant() {
  if (curAssistant) return;
  const log = document.getElementById("mChatLog");
  curAssistant = document.createElement("div");
  curAssistant.className = "m-msg assistant";
  const det = document.createElement("details");
  det.style.display = "none";
  det.innerHTML = `<summary class="m-muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt m-muted" style="margin-top:4px;"></div>`;
  curReason = det;
  curContent = document.createElement("div");
  curAssistant.appendChild(det);
  curAssistant.appendChild(curContent);
  log.appendChild(curAssistant);
}

function renderMobileHistory(messages) {
  const log = document.getElementById("mChatLog");
  log.innerHTML = "";
  curAssistant = null;
  curContent = null;
  curReason = null;
  if (!Array.isArray(messages) || messages.length === 0) {
    const sys = document.createElement("div");
    sys.className = "m-sys";
    sys.textContent = "NINE-Agent v0.2.0 モバイル UI 準備完了。";
    log.appendChild(sys);
    return;
  }
  for (const m of messages) {
    if (m.role === "user" && m.content) {
      appendMsg("user", m.content);
    } else if (m.role === "assistant") {
      if (m.reasoning_content || m.content) {
        const div = document.createElement("div");
        div.className = "m-msg assistant";
        if (m.reasoning_content) {
          const det = document.createElement("details");
          det.innerHTML = `<summary class="m-muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt m-muted" style="margin-top:4px;">${escHtml(m.reasoning_content)}</div>`;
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
          card.className = "m-tool";
          const fn = (tc.function && tc.function.name) || "tool";
          const args = (tc.function && tc.function.arguments) || "";
          card.innerHTML = `<div class="m-tool-head"><span>⚙ ${escHtml(fn)}</span><span>履歴</span></div>
            <div class="m-mono m-muted">${escHtml(args.slice(0, 180))}</div>`;
          log.appendChild(card);
        }
      }
    } else if (m.role === "tool" && m.content) {
      const card = document.createElement("div");
      card.className = "m-tool";
      card.innerHTML = `<div class="m-tool-head"><span>📦 ${escHtml(m.name || "tool")}</span><span>結果</span></div>
        <details><summary class="m-muted" style="cursor:pointer;margin-top:4px;">出力を表示</summary><pre class="m-tool-out">${escHtml(m.content.slice(0, 2500))}</pre></details>`;
      log.appendChild(card);
    } else if (m.role === "system" && m.content) {
      appendMsg("info", m.content);
    }
  }
  scrollChat();
}

function openImgModal(src) {
  document.getElementById("imgModalSrc").src = src;
  document.getElementById("imgModal").style.display = "flex";
}
function closeImgModal() {
  document.getElementById("imgModal").style.display = "none";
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

  // Global events
  if (ev.type === "telemetry_updated") {
    renderTel(ev.telemetry);
    return;
  }
  if (ev.type === "resync_required") {
    if (typeof ev.latest_seq === "number" && ev.latest_seq > lastSeq) {
      lastSeq = ev.latest_seq;
    }
    appendMsg("info", `再同期を実行中... (${ev.reason || "lag"})`);
    if (activeSessionId) {
      mReloadSnapshot(activeSessionId, true).catch(() => {});
    }
    return;
  }
  if (ev.type === "session_updated") {
    mLoadSessions().catch(() => {});
    return;
  }

  // Always show persistence failure alerts
  if (ev.type === "persistence_failed") {
    const sidTag = ev.session_id ? ` [${ev.session_id}]` : "";
    const msg = `⚠ 保存失敗${sidTag} (${ev.operation}): ${ev.message}`;
    mShowPersistBanner(msg);
    if (!ev.session_id || !activeSessionId || ev.session_id === activeSessionId) {
      appendMsg("err", msg);
    }
    return;
  }

  // Strict session isolation: never pollute the mobile session with PC session events
  if (ev.session_id && activeSessionId && ev.session_id !== activeSessionId) {
    if (["turn_started", "turn_completed", "turn_cancelled", "turn_state_changed"].includes(ev.type)) {
      mLoadSessions().catch(() => {});
    }
    return;
  }

  // Receiving live events means initial replay should not wipe live cards
  initialReplayed = true;

  switch (ev.type) {
    case "turn_started":
      if (ev.session_id && !activeSessionId) activeSessionId = ev.session_id;
      activeTurnId = ev.turn_id || null;
      curAssistant = null;
      appendMsg("user", ev.user_input);
      mUpdateTurnState("running");
      break;
    case "turn_state_changed":
      if (ev.turn_id) activeTurnId = ev.turn_id;
      mUpdateTurnState(ev.state, ev.detail);
      break;
    case "reasoning_delta":
      ensureAssistant();
      curReason.style.display = "block";
      curReason.querySelector(".rtxt").textContent += ev.delta;
      scrollChat();
      break;
    case "content_delta":
      ensureAssistant();
      curContent.textContent += ev.delta;
      scrollChat();
      break;
    case "tool_call_started": {
      curAssistant = null;
      const log = document.getElementById("mChatLog");
      const card = document.createElement("div");
      card.className = "m-tool";
      card.id = `mtc-${ev.call_id}`;
      card.innerHTML = `<div class="m-tool-head"><span>⚙ ${escHtml(ev.name)}</span><span>実行中...</span></div>
        <div class="m-mono m-muted">${escHtml((ev.arguments || "").slice(0, 180))}</div>`;
      log.appendChild(card);
      scrollChat();
      break;
    }
    case "approval_required":
      pendingReqId = ev.request_id;
      document.getElementById("mApprovalText").textContent =
        `[${ev.risk}${ev.side_effect ? ` / ${ev.side_effect}` : ""}] ${ev.tool_name} ${(ev.arguments || "").slice(0, 220)}`;
      document.getElementById("mApprovalSheet").style.display = "block";
      scrollChat();
      break;
    case "approval_resolved":
      if (!pendingReqId || pendingReqId === ev.request_id) {
        document.getElementById("mApprovalSheet").style.display = "none";
        pendingReqId = null;
      }
      break;
    case "tool_call_completed": {
      const log = document.getElementById("mChatLog");
      const card = document.getElementById(`mtc-${ev.call_id}`) || document.createElement("div");
      card.className = "m-tool";
      const badge = ev.output && ev.output.ok ? "✅" : "❌";
      let html = `<div class="m-tool-head"><span>${badge} ${escHtml(ev.name)}</span><span>${escHtml(ev.duration_ms)}ms</span></div>`;
      html += `<details ${ev.output && ev.output.ok ? "" : "open"}><summary class="m-muted" style="cursor:pointer;margin-top:4px;">出力を表示</summary><pre class="m-tool-out">${escHtml(((ev.output && ev.output.content) || "").slice(0, 2500))}</pre></details>`;
      if (ev.output && ev.output.diff) {
        html += `<div class="m-diff">${renderDiffHtml(ev.output.diff)}</div>`;
      }
      if (ev.output && ev.output.artifact_path) {
        const fname = ev.output.artifact_path.split(/[\\/]/).pop();
        const url = `/api/artifacts/${encodeURIComponent(fname)}?t=${Date.now()}`;
        html += `<img class="m-shot-img" src="${url}" alt="${escHtml(fname)}" onclick="openImgModal(this.src)" />`;
      }
      card.innerHTML = html;
      if (!card.parentElement) log.appendChild(card);
      scrollChat();
      break;
    }
    case "turn_completed": {
      curAssistant = null;
      activeTurnId = null;
      mUpdateTurnState("completed");
      document.getElementById("mApprovalSheet").style.display = "none";
      pendingReqId = null;
      const t = ev.timings || {};
      const acc = t.draft_n > 0 ? ` | DFlash ${((t.draft_n_accepted / t.draft_n) * 100).toFixed(0)}%` : "";
      appendMsg("info", `完了 (${ev.steps}step | ${(t.predicted_per_second || 0).toFixed(1)} t/s | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms${acc})`);
      mRefreshState().catch(() => {});
      break;
    }
    case "turn_cancelled":
      curAssistant = null;
      activeTurnId = null;
      mUpdateTurnState("cancelled");
      document.getElementById("mApprovalSheet").style.display = "none";
      pendingReqId = null;
      appendMsg("info", `⏹ 中断しました: ${ev.reason || "cancelled"}`);
      mRefreshState().catch(() => {});
      break;
    case "info":
      appendMsg("info", ev.message);
      mRefreshState().catch(() => {});
      break;
    case "error":
      curAssistant = null;
      activeTurnId = null;
      mUpdateTurnState("failed");
      document.getElementById("mApprovalSheet").style.display = "none";
      pendingReqId = null;
      appendMsg("err", ev.message);
      break;
  }
}

function mSend() {
  const inp = document.getElementById("mPrompt");
  const text = inp.value.trim();
  if (!text) return;
  if (!ws || ws.readyState !== 1) {
    appendMsg("err", "WebSocket 再接続中です。数秒後にもう一度お試しください。");
    connectWs();
    return;
  }
  initialReplayed = true;
  const execSel = document.getElementById("mExecModeSel");
  ws.send(JSON.stringify({
    action: "send",
    text,
    session_id: activeSessionId,
    client_id: clientId,
    execution_mode: execSel ? execSel.value : undefined,
  }));
  inp.value = "";
  inp.style.height = "auto";
}

async function mCancel() {
  if (!activeSessionId) return;
  mUpdateTurnState("cancelling");
  if (ws && ws.readyState === 1) {
    ws.send(JSON.stringify({
      action: "cancel",
      session_id: activeSessionId,
      turn_id: activeTurnId,
    }));
  } else {
    await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/cancel`, { method: "POST" }).catch(() => {});
  }
}

function mQuick(text) {
  document.getElementById("mPrompt").value = text;
  mSend();
}

function mQuickSwitch(text) {
  const firstTab = document.querySelector(".m-tab");
  mTab("chat", firstTab);
  mQuick(text);
}

function mApprove(decision) {
  if (!pendingReqId || !ws || ws.readyState !== 1) return;
  ws.send(JSON.stringify({ action: "approve", request_id: pendingReqId, decision }));
  document.getElementById("mApprovalSheet").style.display = "none";
  pendingReqId = null;
}

function mTab(name, btn) {
  document.querySelectorAll(".m-tab").forEach((b) => b.classList.remove("active"));
  document.querySelectorAll(".m-view").forEach((v) => v.classList.remove("active"));
  if (btn) btn.classList.add("active");
  document.getElementById(`view-${name}`).classList.add("active");
  if (name === "files") mLoadFiles(currentDir);
  if (name === "control") {
    mRefreshState();
    mLoadMemories();
    mLoadSessions();
    mLoadMobileInfo();
  }
}

function mShowCodeSub(name, btn) {
  document.querySelectorAll(".m-stab").forEach((b) => b.classList.remove("active"));
  document.querySelectorAll(".m-subpane").forEach((p) => p.classList.remove("active"));
  if (btn) btn.classList.add("active");
  document.getElementById(`sub-${name}`).classList.add("active");
  if (name === "diff") mLoadGitDiff();
  if (name === "undo") mRefreshState();
}

async function mCapturePc() {
  const btn = document.getElementById("mShotBtn");
  const meta = document.getElementById("mShotMeta");
  btn.disabled = true;
  meta.textContent = "PC 画面を撮影中...";
  try {
    const r = await mFetch("/api/pc/screenshot", { method: "POST" }).then((x) => x.json());
    if (r.ok && r.artifact_url) {
      const img = document.getElementById("mShotImg");
      img.src = `${r.artifact_url}?t=${Date.now()}`;
      document.getElementById("mShotWrap").style.display = "block";
      meta.textContent = `撮影完了 (${r.timestamp}) — ${r.content}`;
    } else {
      meta.textContent = `撮影エラー: ${r.error || r.content || "unknown"}`;
    }
  } catch (e) {
    meta.textContent = `エラー: ${e.message}`;
  } finally {
    btn.disabled = false;
  }
}

async function mLoadWindows() {
  const el = document.getElementById("mWinList");
  el.textContent = "取得中...";
  try {
    const r = await mFetch("/api/pc/windows").then((x) => x.json());
    el.textContent = r.content || r.error || "(なし)";
  } catch (e) {
    el.textContent = `エラー: ${e.message}`;
  }
}

async function mLoadFiles(dir) {
  currentDir = dir || ".";
  const r = await mFetch(`/api/files?path=${encodeURIComponent(currentDir)}`).then((x) => x.json());
  document.getElementById("mCurDir").textContent = r.dir || ".";
  const list = document.getElementById("mFileList");
  list.innerHTML = (r.entries || []).map((e) => {
    const safe = escJsStr(e.path);
    const fn = e.is_dir ? `mLoadFiles('${safe}')` : `mViewFile('${safe}')`;
    return `<div class="m-item m-mono" onclick="${fn}">${e.is_dir ? "📁" : "📄"} ${escHtml(e.name)}</div>`;
  }).join("") || `<div class="m-muted">ファイルなし</div>`;
}

function mUpDir() {
  if (!currentDir || currentDir === ".") return;
  const parts = currentDir.replace(/\\/g, "/").split("/").filter(Boolean);
  parts.pop();
  mLoadFiles(parts.length ? parts.join("/") : ".");
}

async function mViewFile(path) {
  const r = await mFetch(`/api/file?path=${encodeURIComponent(path)}`).then((x) => x.json());
  document.getElementById("mFileViewerName").textContent = path;
  document.getElementById("mFileContent").textContent = r.content || r.error || "";
  document.getElementById("mFileViewerCard").style.display = "block";
}

async function mLoadGitDiff() {
  const box = document.getElementById("mGitDiffBox");
  box.textContent = "取得中...";
  const r = await mFetch("/api/git/diff").then((x) => x.json());
  box.innerHTML = renderDiffHtml(r.content || "(差分なし)");
}

async function mUndo() {
  const r = await mFetch("/api/undo", { method: "POST" }).then((x) => x.json());
  appendMsg(r.ok ? "info" : "err", r.message);
  mRefreshState();
}

async function mCompact() {
  const url = activeSessionId
    ? `/api/sessions/${encodeURIComponent(activeSessionId)}/compact`
    : "/api/compact";
  const r = await mFetch(url, { method: "POST" }).then((x) => x.json());
  appendMsg(r.ok ? "info" : "err", r.message);
  if (r.ok && activeSessionId) {
    await mReloadSnapshot(activeSessionId, true);
  }
  mRefreshState();
}

async function mChangeMode(mode) {
  await mFetch("/api/mode", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ mode }),
  });
  appendMsg("info", `承認モードを ${mode} に変更しました`);
}

async function mChangeExecMode(mode) {
  const r = await mFetch("/api/mode/execution", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ mode }),
  }).then((x) => x.json());
  if (!r.error) {
    appendMsg("info", `実行モードを ${r.execution_mode} に変更しました`);
  }
}

async function mSwitchProfile() {
  const profile = document.getElementById("mProfileSel").value;
  appendMsg("info", `NINE-Core を ${profile} へ切替中...`);
  const r = await mFetch("/api/profile", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ profile }),
  }).then((x) => x.json());
  appendMsg(r.error ? "err" : "info", r.error ? `切替エラー: ${r.error}` : `プロファイル切替完了: ${profile}`);
  mRefreshState();
}

async function mLoadMemories() {
  const q = document.getElementById("mMemSearch").value || "";
  const r = await mFetch(`/api/memory?q=${encodeURIComponent(q)}`).then((x) => x.json());
  document.getElementById("mMemList").innerHTML = (r.memories || []).map((m) => `
    <div class="m-item">
      <div class="m-card-head" style="margin-bottom:4px;font-size:13px;">
        <span>${m.pinned ? "📌 " : ""}${escHtml(m.title)}</span>
        <span class="m-row">
          <button class="m-btn xs sec" type="button" onclick="mPinMem(${Number(m.id)}, ${!m.pinned})">${m.pinned ? "解除" : "固定"}</button>
          <button class="m-btn xs bad" type="button" onclick="mDelMem(${Number(m.id)})">×</button>
        </span>
      </div>
      <div class="m-muted">${escHtml(m.content)}</div>
    </div>`).join("") || `<div class="m-muted">記憶はまだありません</div>`;
}

async function mAddMemory() {
  const title = document.getElementById("mMemTitle").value.trim();
  const content = document.getElementById("mMemContent").value.trim();
  if (!title || !content) return;
  const res = await mFetch("/api/memory", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      title,
      content,
      category: document.getElementById("mMemCat").value,
      pinned: document.getElementById("mMemPin").checked,
    }),
  }).then((x) => x.json());
  if (!res.ok) {
    mShowPersistBanner(`⚠ 記憶保存失敗: ${res.error || "unknown"}`);
    return;
  }
  document.getElementById("mMemTitle").value = "";
  document.getElementById("mMemContent").value = "";
  mLoadMemories();
}

async function mPinMem(id, pinned) {
  await mFetch(`/api/memory/${id}/pin`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ pinned }),
  });
  mLoadMemories();
}

async function mDelMem(id) {
  await mFetch(`/api/memory/${id}`, { method: "DELETE" });
  mLoadMemories();
}

async function mLoadSessions() {
  const r = await mFetch("/api/sessions").then((x) => x.json());
  if (!activeSessionId && r.active) activeSessionId = r.active;
  const selected = activeSessionId || r.active;
  document.getElementById("mSessList").innerHTML = (r.sessions || []).map((s) => {
    const active = s.id === selected;
    const safeId = escJsStr(s.id);
    const flags = [
      isTurnActive(s.turn_state) ? "⏳" : "",
      s.unsaved ? "⚠未保存" : "",
    ].filter(Boolean).join(" ");
    return `<div class="m-item ${active ? "active" : ""}" onclick="mResumeSession('${safeId}')">
      <div class="m-row" style="justify-content:space-between;"><b>${active ? "● " : ""}${escHtml(s.title || s.id)}</b>
        <button class="m-btn xs bad" onclick="event.stopPropagation(); mDeleteSession('${safeId}')">×</button></div>
      <div class="m-mono m-muted">${escHtml(s.id)} • ${escHtml(s.message_count)} msgs ${escHtml(flags)}</div>
    </div>`;
  }).join("") || `<div class="m-muted">履歴なし</div>`;
}

async function mReloadSnapshot(id, renderMessages) {
  if (!id) return false;
  const r = await mFetch(`/api/sessions/${encodeURIComponent(id)}`).then((x) => x.json());
  if (!r.ok) return false;
  activeSessionId = r.session_id;
  if (typeof r.latest_seq === "number" && r.latest_seq > lastSeq) {
    lastSeq = r.latest_seq;
  }
  const mTitle = document.getElementById("mActiveSessionTitle");
  if (mTitle) mTitle.textContent = r.title || r.session_id;
  const mId = document.getElementById("mActiveSessionId");
  if (mId) mId.textContent = r.session_id;
  mUpdateTurnState(r.turn_state || "idle");
  if (r.unsaved) {
    mShowPersistBanner(`⚠ セッション ${r.session_id} に未保存変更があります`);
  } else {
    mHidePersistBanner();
  }
  mApplyPendingApprovals(r.pending_approvals || []);
  if (renderMessages) {
    initialReplayed = true;
    renderMobileHistory(r.messages || []);
  }
  return true;
}

async function mResumeSession(id) {
  if (sessionBusy || !id || id === activeSessionId) return;
  sessionBusy = true;
  try {
    const ok = await mReloadSnapshot(id, true);
    if (ok) {
      await mLoadSessions();
      mTab("chat", document.querySelector(".m-tab"));
    }
  } finally {
    sessionBusy = false;
  }
}

async function mDeleteSession(id) {
  const r = await mFetch(`/api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }).then((x) => x.json());
  if (r.ok) {
    if (id === activeSessionId) {
      activeSessionId = r.active || null;
      initialReplayed = false;
      if (activeSessionId) {
        await mReloadSnapshot(activeSessionId, true);
      } else {
        document.getElementById("mChatLog").innerHTML = "";
      }
    }
    mLoadSessions();
    mRefreshState();
  }
}

async function mClearSession() {
  const r = await mFetch("/api/sessions", { method: "POST" }).then((x) => x.json());
  if (r.ok) {
    activeSessionId = r.session_id;
    activeTurnId = null;
    initialReplayed = true;
    mUpdateTurnState("idle");
    mHidePersistBanner();
    mApplyPendingApprovals([]);
    document.getElementById("mChatLog").innerHTML = "";
    appendMsg("info", `新しいセッションを開始しました (${r.session_id})`);
    mLoadSessions();
    mTab("chat", document.querySelector(".m-tab"));
  }
}

async function mLoadMobileInfo() {
  try {
    const r = await mFetch("/api/mobile/info").then((x) => x.json());
    const box = document.getElementById("mMobileInfoBox");
    const qr = document.getElementById("mQrWrap");
    if (r.enabled) {
      box.innerHTML = `<div class="m-mono" style="word-break:break-all;">LAN URL: <b>${escHtml(r.mobile_url)}</b></div>`;
      qr.innerHTML = r.qr_svg || "";
    } else {
      box.textContent = "ローカル専用モードで動作中です。";
      qr.innerHTML = "";
    }
  } catch {}
}

function renderTel(t) {
  if (!t) return;
  const pill = document.getElementById("mCorePill");
  const body = document.getElementById("mTelBody");
  const bars = document.getElementById("mGpuBars");
  if (t.connected) {
    pill.className = "m-pill ok";
    pill.textContent = `${t.profile} • ${Number(t.rolling_decode_tps || 0).toFixed(0)}t/s`;
    const df = t.use_dflash
      ? `ON n=${escHtml(t.draft_n_max)}${t.rolling_draft_acceptance != null ? ` (${(t.rolling_draft_acceptance * 100).toFixed(0)}%)` : ""}`
      : "OFF";
    body.innerHTML = `Model: <b>${escHtml(t.model_name)}</b><br/>Profile: ${escHtml(t.profile)} | Split: ${escHtml(t.split_mode)}<br/>DFlash-2: ${df} | ${Number(t.rolling_decode_tps || 0).toFixed(1)} tok/s`;
    const p0 = t.gpu0_vram_total_mib > 0 ? Math.min(100, (t.gpu0_vram_used_mib / t.gpu0_vram_total_mib) * 100) : 0;
    const p1 = t.gpu1_vram_total_mib > 0 ? Math.min(100, (t.gpu1_vram_used_mib / t.gpu1_vram_total_mib) * 100) : 0;
    bars.innerHTML = `
      <div class="m-bar-row">GPU0 RTX 4070 Ti S: ${(t.gpu0_vram_used_mib / 1024).toFixed(1)}/${(t.gpu0_vram_total_mib / 1024).toFixed(0)} GiB • ${t.gpu0_temp_c.toFixed(0)}°C
        <div class="m-bar-track"><div class="m-bar-fill" style="width:${p0.toFixed(1)}%"></div></div>
      </div>
      <div class="m-bar-row">GPU1 RTX 3060: ${(t.gpu1_vram_used_mib / 1024).toFixed(1)}/${(t.gpu1_vram_total_mib / 1024).toFixed(0)} GiB • ${t.gpu1_temp_c.toFixed(0)}°C
        <div class="m-bar-track"><div class="m-bar-fill" style="width:${p1.toFixed(1)}%"></div></div>
      </div>`;
    const sel = document.getElementById("mProfileSel");
    if (sel && t.profile) {
      const opt = Array.from(sel.options).find((o) => o.value === t.profile);
      if (opt) sel.value = t.profile;
    }
  } else {
    pill.className = "m-pill";
    pill.textContent = "オフライン";
    body.textContent = "NINE-Core 未接続";
    bars.innerHTML = "";
  }
}

async function mRefreshState() {
  let st;
  try {
    const q = activeSessionId ? `?session_id=${encodeURIComponent(activeSessionId)}` : "";
    st = await mFetch(`/api/state${q}`).then((x) => x.json());
  } catch {
    return;
  }
  const wsName = (st.workspace || "").split(/[\\/]/).filter(Boolean).pop() || st.workspace;
  if (!activeSessionId && st.session_id) activeSessionId = st.session_id;
  if (typeof st.latest_seq === "number" && !initialReplayed) {
    lastSeq = Math.max(lastSeq, st.latest_seq);
  }
  const mTitle = document.getElementById("mActiveSessionTitle");
  if (mTitle) mTitle.textContent = st.session_title || st.session_id || "-";
  const mId = document.getElementById("mActiveSessionId");
  if (mId) mId.textContent = st.session_id || "-";
  document.getElementById("mWsSub").textContent =
    `${wsName} • ${st.execution_mode || "auto"} • ${st.approval_mode} • ${st.tool_count} tools`;
  if (st.approval_mode) document.getElementById("mModeSel").value = st.approval_mode;
  const execSel = document.getElementById("mExecModeSel");
  if (execSel && st.execution_mode) execSel.value = st.execution_mode;
  mUpdateTurnState(st.turn_state || "idle");
  if (st.unsaved) {
    mShowPersistBanner(`⚠ セッション ${st.session_id} に未保存変更があります`);
  }
  mApplyPendingApprovals(st.pending_approvals || []);
  renderTel(st.telemetry);
  document.getElementById("mCpList").innerHTML = (st.checkpoints || []).slice().reverse().map((c) =>
    `<div class="m-item m-mono">${escHtml(c.timestamp)} ${escHtml(c.summary)}</div>`
  ).join("") || `<div class="m-muted">チェックポイントなし</div>`;

  if (!initialReplayed) {
    initialReplayed = true;
    if (Array.isArray(st.messages) && st.messages.length > 0) {
      renderMobileHistory(st.messages);
    }
    if (Array.isArray(st.recovered_interrupted) && st.recovered_interrupted.length > 0) {
      appendMsg("info", `前回の異常終了から ${st.recovered_interrupted.length} 件の中断タスクを検出しました。`);
    }
  }
}

function toggleVoice() {
  const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
  if (!SR) {
    appendMsg("info", "このブラウザは Web 音声入力に対応していません（キーボードのマイク機能をご利用ください）。");
    return;
  }
  const btn = document.getElementById("mMicBtn");
  if (speechRec) {
    speechRec.stop();
    speechRec = null;
    btn.classList.remove("recording");
    return;
  }
  speechRec = new SR();
  speechRec.lang = "ja-JP";
  speechRec.interimResults = false;
  btn.classList.add("recording");
  speechRec.onresult = (e) => {
    const txt = e.results[0][0].transcript;
    const inp = document.getElementById("mPrompt");
    inp.value = (inp.value ? inp.value + " " : "") + txt;
  };
  speechRec.onend = () => {
    speechRec = null;
    btn.classList.remove("recording");
  };
  speechRec.start();
}

const promptEl = document.getElementById("mPrompt");
promptEl.addEventListener("input", () => {
  promptEl.style.height = "auto";
  promptEl.style.height = Math.min(promptEl.scrollHeight, 120) + "px";
});
promptEl.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    mSend();
  }
});

async function bootMobile() {
  await mRefreshState();
  mLoadSessions().catch(() => {});
  connectWs();
}

bootMobile().catch(() => {});
setInterval(() => { if (!authRequired) mRefreshState().catch(() => {}); }, 5000);
