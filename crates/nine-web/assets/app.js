let ws = null;
let wsReconnectTimer = null;
let wsBackoffMs = 1000;
let lastSeq = 0;
let curAssistantDiv = null;
let curContentEl = null;
let curReasonEl = null;
let curRawContent = "";
let mdRenderRaf = null;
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
let cachedSessionMessages = [];
let ctxModalData = null;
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
  return ["queued", "running", "waiting_for_approval", "executing_tool", "tool_execution", "compacting", "retrying", "cancelling"].includes(state);
}

function updateTurnState(state, detail) {
  activeTurnState = state || "idle";
  const badge = document.getElementById("turnStateBadge");
  if (badge) {
    badge.textContent = detail ? `${activeTurnState} (${detail})` : activeTurnState;
    if (isTurnActive(activeTurnState)) badge.className = "pill warn";
    else if (activeTurnState === "failed" || activeTurnState === "interrupted" || activeTurnState === "incomplete_response") badge.className = "pill bad";
    else if (activeTurnState === "completed") badge.className = "pill ok";
    else if (activeTurnState === "awaiting_user") badge.className = "pill warn";
    else badge.className = "pill muted";
  }
  const active = isTurnActive(activeTurnState);
  const sendBtn = document.getElementById("sendBtn");
  const cancelBtn = document.getElementById("cancelBtn");
  if (sendBtn) sendBtn.disabled = active;
  document.getElementById("duringTurn").hidden = !active;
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
  document.getElementById("btnApprAlways").hidden = req.reason?.includes("[one turn only]") || false;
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
    } catch (err) { console.error("Cannot render Agent event",err); }
  };
  ws.onclose = () => {
    Desk.disconnect();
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

function renderMarkdownInto(el, rawText) {
  if (!el) return;
  if (window.NineMarkdown && typeof window.NineMarkdown.render === "function") {
    el.innerHTML = window.NineMarkdown.render(rawText || "");
  } else {
    el.textContent = rawText || "";
  }
}

function scrollChatIfNearBottom(force = false) {
  const log = document.getElementById("chatLog");
  if (!log) return;
  if (force || log.scrollHeight - log.scrollTop - log.clientHeight < 140) {
    log.scrollTop = log.scrollHeight;
  }
}

function flushAssistantRender() {
  if (mdRenderRaf !== null) {
    cancelAnimationFrame(mdRenderRaf);
    mdRenderRaf = null;
  }
  if (curContentEl) {
    renderMarkdownInto(curContentEl, curRawContent);
    scrollChatIfNearBottom();
  }
}

function scheduleAssistantRender() {
  if (mdRenderRaf !== null) return;
  mdRenderRaf = requestAnimationFrame(() => {
    mdRenderRaf = null;
    if (curContentEl) {
      renderMarkdownInto(curContentEl, curRawContent);
      scrollChatIfNearBottom();
    }
  });
}

function resetAssistantStream(flush = false) {
  if (flush) {
    flushAssistantRender();
  } else if (mdRenderRaf !== null) {
    cancelAnimationFrame(mdRenderRaf);
    mdRenderRaf = null;
  }
  curAssistantDiv = null;
  curContentEl = null;
  curReasonEl = null;
  curRawContent = "";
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
  curContentEl.className = "md-body";
  curRawContent = "";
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

function summarizeToolArgs(rawArgs) {
  const s = String(rawArgs || "").trim();
  if (!s) return "";
  try {
    const obj = JSON.parse(s);
    if (obj && typeof obj === "object") {
      if (obj.command || obj.cmd) return `$ ${String(obj.command || obj.cmd)}`;
      if (obj.path || obj.file_path) return String(obj.path || obj.file_path);
      if (obj.url) return String(obj.url);
      if (obj.query || obj.pattern) return String(obj.query || obj.pattern);
      const first = Object.entries(obj)[0];
      if (first) return `${first[0]}=${typeof first[1] === "string" ? first[1] : JSON.stringify(first[1])}`;
    }
  } catch {}
  return s.replace(/\s+/g, " ");
}

function formatToolArgsPretty(rawArgs) {
  const s = String(rawArgs || "").trim();
  if (!s) return "";
  try {
    return JSON.stringify(JSON.parse(s), null, 2);
  } catch {
    return s;
  }
}

function populateToolCard(card, opts) {
  const {
    badge = "⚙",
    name = "tool",
    meta = "",
    args = "",
    outputText = "",
    diff = "",
    artifactPath = "",
    statusClass = "",
    open = false,
  } = opts || {};
  card.className = `tool-card${statusClass ? ` ${statusClass}` : ""}`;
  if (args) card.dataset.args = args;
  card.open = Boolean(open);
  const preview = summarizeToolArgs(args || card.dataset.args || "").slice(0, 90);
  const prettyArgs = formatToolArgsPretty(args || card.dataset.args || "");

  let bodyHtml = "";
  if (prettyArgs) {
    bodyHtml += `<div class="tool-sec-label">パラメータ</div><pre class="tool-out">${escHtml(prettyArgs.slice(0, 2500))}</pre>`;
  }
  if (outputText) {
    bodyHtml += `<div class="tool-sec-label">出力</div><pre class="tool-out">${escHtml(outputText.slice(0, 4000))}</pre>`;
  }
  if (diff) {
    bodyHtml += `<div class="tool-sec-label">差分</div><div class="diff-box">${renderDiffHtml(diff)}</div>`;
  }
  if (artifactPath) {
    const fname = artifactPath.split(/[\\/]/).pop();
    const ext = (fname.split(".").pop() || "").toLowerCase();
    const url = mediaUrlForPath(artifactPath);
    const dlUrl = `${url}${url.includes("?") ? "&" : "?"}download=1`;
    if (["png", "jpg", "jpeg", "webp", "gif"].includes(ext)) {
      bodyHtml += `<div class="tool-sec-label">キャプチャ / レンダリング</div><img class="shot-img" src="${escHtml(url)}" alt="${escHtml(fname)}" onclick="openImgModal(this.src,this.alt)" />`;
    } else if (ext === "mp4") {
      bodyHtml += `<div class="tool-sec-label">動画出力</div><video class="shot-img" controls playsinline preload="metadata" src="${escHtml(url)}"></video><div style="margin-top:4px;"><a class="btn xs sec" href="${escHtml(dlUrl)}" style="text-decoration:none;">⬇ ${escHtml(fname)} をダウンロード</a></div>`;
    } else {
      bodyHtml += `<div class="tool-sec-label">生成ファイル</div><div class="row-sm" style="margin-top:2px;"><span class="mono">🧊 ${escHtml(fname)}</span><a class="btn xs" href="${escHtml(dlUrl)}" style="text-decoration:none;">⬇ ダウンロード</a></div>`;
    }
  }
  if (!bodyHtml) {
    bodyHtml = `<div class="muted">ログ出力なし</div>`;
  }

  card.innerHTML = `<summary class="tool-head">
      <span class="tool-head-left">
        <span class="tool-chevron">▸</span>
        <span class="tool-name">${escHtml(badge)} ${escHtml(name)}</span>
        ${preview ? `<span class="tool-arg-preview">${escHtml(preview)}</span>` : ""}
      </span>
      <span class="tool-meta">${escHtml(meta)}</span>
    </summary>
    <div class="tool-body">${bodyHtml}</div>`;
}

function toggleAllToolCards() {
  const cards = Array.from(document.querySelectorAll("#chatLog details.tool-card"));
  if (cards.length === 0) return;
  const anyClosed = cards.some((c) => !c.open);
  cards.forEach((c) => { c.open = anyClosed; });
  const btn = document.getElementById("toggleToolsBtn");
  if (btn) btn.textContent = anyClosed ? "📁 ツール折畳" : "📂 ツール展開";
}

async function copyTextToClipboard(text, label) {
  const val = String(text ?? "");
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(val);
    } else {
      throw new Error("clipboard api unavailable");
    }
  } catch {
    const ta = document.createElement("textarea");
    ta.value = val;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    document.body.removeChild(ta);
  }
  const st = document.getElementById("ctxStatus");
  if (st && document.getElementById("contextModal")?.style.display === "flex") {
    st.textContent = `✓ ${label || "テキスト"}をコピーしました (${val.length} 文字)`;
  }
  appendMsg("info", `📋 ${label || "テキスト"}をコピーしました (${val.length} 文字)`);
}

function formatMessagesAsMarkdown(messages, summaryObj) {
  const parts = [];
  if (summaryObj && typeof summaryObj === "object") {
    parts.push("## Structured Summary\n```json\n" + JSON.stringify(summaryObj, null, 2) + "\n```");
  }
  (messages || []).forEach((m, i) => {
    const head = `### [${i}] ${m.role}${m.name ? ` (${m.name})` : ""}`;
    const body = [];
    if (m.reasoning_content) body.push(`<details><summary>reasoning</summary>\n\n${m.reasoning_content}\n</details>`);
    if (m.content) body.push(m.content);
    if (Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
      body.push("```json\n" + JSON.stringify(m.tool_calls, null, 2) + "\n```");
    }
    parts.push(`${head}\n${body.join("\n\n")}`);
  });
  return parts.join("\n\n---\n\n");
}

function findPrevUserIndex(messages, idx) {
  for (let i = idx - 1; i >= 0; i--) {
    if (messages[i] && messages[i].role === "user") return i;
  }
  return -1;
}

function makeMsgActionBar(index, role, messages) {
  const bar = document.createElement("div");
  bar.className = "msg-actions";
  const msg = messages[index] || {};
  const copyBtn = document.createElement("button");
  copyBtn.type = "button";
  copyBtn.className = "msg-act-btn";
  copyBtn.textContent = "📋 コピー";
  copyBtn.onclick = () => copyTextToClipboard(msg.content || "", `メッセージ[${index}]`);
  bar.appendChild(copyBtn);

  const editBtn = document.createElement("button");
  editBtn.type = "button";
  editBtn.className = "msg-act-btn";
  editBtn.textContent = "✎ 編集";
  editBtn.onclick = () => openInlineMessageEdit(bar.parentElement, index, role);
  bar.appendChild(editBtn);

  if (role === "user") {
    const resendBtn = document.createElement("button");
    resendBtn.type = "button";
    resendBtn.className = "msg-act-btn resend";
    resendBtn.textContent = "↻ 再送信";
    resendBtn.title = "このメッセージから再送信（以降の履歴を置換）";
    resendBtn.onclick = () => resendFromMessage(index, null);
    bar.appendChild(resendBtn);
  } else if (role === "assistant") {
    const prevUser = findPrevUserIndex(messages, index);
    if (prevUser >= 0) {
      const regenBtn = document.createElement("button");
      regenBtn.type = "button";
      regenBtn.className = "msg-act-btn resend";
      regenBtn.textContent = "↻ 再生成";
      regenBtn.title = `直前の user[${prevUser}] から再送信`;
      regenBtn.onclick = () => resendFromMessage(prevUser, null);
      bar.appendChild(regenBtn);
    }
  }
  return bar;
}

function openInlineMessageEdit(bubble, index, role) {
  if (!bubble || bubble.querySelector(".msg-edit-box")) return;
  if (isTurnActive(activeTurnState)) {
    appendMsg("err", "ターン実行中は編集できません。中断してから編集してください。");
    return;
  }
  const orig = cachedSessionMessages[index] || {};
  const box = document.createElement("div");
  box.className = "msg-edit-box";
  const ta = document.createElement("textarea");
  ta.value = orig.content || "";
  const btns = document.createElement("div");
  btns.className = "msg-edit-btns";

  const saveBtn = document.createElement("button");
  saveBtn.type = "button";
  saveBtn.className = "btn xs ok";
  saveBtn.textContent = "💾 保存";
  saveBtn.onclick = async () => {
    const ok = await saveSessionMessageEdit(index, ta.value);
    if (ok) await reloadSessionSnapshot(activeSessionId, true);
  };
  btns.appendChild(saveBtn);

  if (role === "user") {
    const saveResendBtn = document.createElement("button");
    saveResendBtn.type = "button";
    saveResendBtn.className = "btn xs";
    saveResendBtn.textContent = "↻ 保存して再送信";
    saveResendBtn.onclick = async () => {
      await resendFromMessage(index, ta.value);
    };
    btns.appendChild(saveResendBtn);
  }

  const cancelBtn = document.createElement("button");
  cancelBtn.type = "button";
  cancelBtn.className = "btn xs sec";
  cancelBtn.textContent = "キャンセル";
  cancelBtn.onclick = () => box.remove();
  btns.appendChild(cancelBtn);

  box.appendChild(ta);
  box.appendChild(btns);
  bubble.appendChild(box);
  ta.focus();
}

async function saveSessionMessageEdit(index, content) {
  if (!activeSessionId) return false;
  try {
    const r = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/messages/${index}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ content }),
    });
    const data = await r.json();
    if (!r.ok || !data.ok) {
      appendMsg("err", `コンテキスト編集失敗: ${data.error || r.status}`);
      return false;
    }
    cachedSessionMessages = data.messages || [];
    refreshState().catch(() => {});
    return true;
  } catch (e) {
    appendMsg("err", `コンテキスト編集エラー: ${e.message || e}`);
    return false;
  }
}

async function resendFromMessage(index, overrideContent) {
  if (!activeSessionId) return;
  if (isTurnActive(activeTurnState)) {
    appendMsg("err", "ターン実行中は再送信できません。先に中断してください。");
    return;
  }
  const draft = overrideContent ?? cachedSessionMessages[index]?.content ?? "";
  if (Desk.routeResend(draft)) {
    closeContextModal();
    Desk.insert(draft);
    Desk.status("引用または個別指定を含むため、履歴を置換せず原稿へ戻しました。");
    return;
  }
  const hasLaterTurns = cachedSessionMessages.slice(index + 1).some((m) => m.role === "user");
  if (hasLaterTurns) {
    if (!confirm(`メッセージ[${index}]から再送信します。これ以降の会話履歴は置換されます。よろしいですか？`)) {
      return;
    }
  }
  const body = { index, client_id: clientId };
  if (overrideContent !== null && overrideContent !== undefined) body.content = overrideContent;
  try {
    const r = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/resend`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = await r.json();
    if (!r.ok || !data.ok) {
      appendMsg("err", `再送信失敗: ${data.error || r.status}`);
      return;
    }
    closeContextModal();
    updateTurnState("queued", "resending");
    await reloadSessionSnapshot(activeSessionId, true);
  } catch (e) {
    appendMsg("err", `再送信エラー: ${e.message || e}`);
  }
}

async function copyFullContext(fmt) {
  if (!activeSessionId) return;
  try {
    const r = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context`).then((x) => x.json());
    if (!r.ok) {
      appendMsg("err", `コンテキスト取得失敗: ${r.error || "unknown"}`);
      return;
    }
    const text = fmt === "json"
      ? JSON.stringify({ session_id: r.session_id, title: r.title, summary: r.summary, messages: r.messages }, null, 2)
      : formatMessagesAsMarkdown(r.messages, r.summary);
    await copyTextToClipboard(text, fmt === "json" ? "コンテキストJSON" : "コンテキストMarkdown");
  } catch (e) {
    appendMsg("err", `コピー失敗: ${e.message || e}`);
  }
}

function switchCtxTab(name) {
  ["messages", "summary", "raw"].forEach((t) => {
    const cap = t[0].toUpperCase() + t.slice(1);
    document.getElementById(`ctxTabBtn${cap}`)?.classList.toggle("active", t === name);
    document.getElementById(`ctxTab${cap}`)?.classList.toggle("active", t === name);
  });
}

async function openContextModal() {
  const modal = document.getElementById("contextModal");
  if (!modal) return;
  modal.style.display = "flex";
  await loadContextModal();
}

function closeContextModal() {
  const modal = document.getElementById("contextModal");
  if (modal) modal.style.display = "none";
}

async function loadContextModal() {
  if (!activeSessionId) return;
  const stEl = document.getElementById("ctxStatus");
  if (stEl) stEl.textContent = "読み込み中...";
  try {
    const data = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context`).then((r) => r.json());
    if (!data.ok) {
      if (stEl) stEl.textContent = `取得失敗: ${data.error || "unknown"}`;
      return;
    }
    ctxModalData = data;
    cachedSessionMessages = data.messages || [];
    const b = data.budget || {};
    const pill = document.getElementById("ctxBudgetPill");
    if (pill) {
      const pct = Math.round((b.usage_ratio || 0) * 100);
      pill.textContent = `~${b.total_used_tokens || 0} / ${b.model_context_limit || 0} tok (${pct}%) • v${data.summary_version || 0}`;
      pill.className = pct >= 75 ? "pill warn" : "pill ok";
    }
    renderCtxModalMessages(data.messages || []);
    const sumJson = data.summary ? JSON.stringify(data.summary, null, 2) : "";
    const sumArea = document.getElementById("ctxSummaryArea");
    if (sumArea) sumArea.value = sumJson;
    const sumMeta = document.getElementById("ctxSummaryMeta");
    if (sumMeta) {
      sumMeta.textContent = data.summary
        ? `summary_version=${data.summary_version} • ${sumJson.length} chars`
        : `要約なし (summary_version=${data.summary_version || 0})`;
    }
    const rawArea = document.getElementById("ctxRawArea");
    if (rawArea) rawArea.value = JSON.stringify(data.messages || [], null, 2);
    if (stEl) stEl.textContent = `セッション ${data.session_id} (${(data.messages || []).length} 件)`;
  } catch (e) {
    if (stEl) stEl.textContent = `エラー: ${e.message || e}`;
  }
}

function renderCtxModalMessages(messages) {
  const list = document.getElementById("ctxMsgList");
  if (!list) return;
  list.innerHTML = "";
  if (!messages.length) {
    list.innerHTML = `<div class="muted">メッセージはありません。</div>`;
    return;
  }
  messages.forEach((m, i) => {
    const card = document.createElement("div");
    card.className = "ctx-msg-item";
    const hdr = document.createElement("div");
    hdr.className = "row-sm";
    const meta = m.name ? ` • ${m.name}` : (m.tool_call_id ? ` • ${m.tool_call_id}` : "");
    hdr.innerHTML = `<span><span class="ctx-role ${escHtml(m.role)}">${escHtml(m.role)}</span> <span class="mono muted">#${i}${escHtml(meta)}</span></span>`;
    Desk.stamp(hdr, m.timestamp);
    const btnRow = document.createElement("span");
    btnRow.style.display = "flex";
    btnRow.style.gap = "5px";

    const ta = document.createElement("textarea");
    ta.rows = Math.min(8, Math.max(2, String(m.content || "").split("\n").length));
    ta.className = "ctx-textarea";
    ta.style.minHeight = "54px";
    ta.value = m.content || "";

    const cp = document.createElement("button");
    cp.type = "button";
    cp.className = "btn xs sec";
    cp.textContent = "📋 コピー";
    cp.onclick = () => copyTextToClipboard(ta.value, `メッセージ[${i}]`);
    btnRow.appendChild(cp);

    const sv = document.createElement("button");
    sv.type = "button";
    sv.className = "btn xs ok";
    sv.textContent = "💾 保存";
    sv.onclick = async () => {
      const ok = await saveSessionMessageEdit(i, ta.value);
      if (ok) {
        await reloadSessionSnapshot(activeSessionId, true);
        await loadContextModal();
      }
    };
    btnRow.appendChild(sv);

    if (m.role === "user") {
      const rs = document.createElement("button");
      rs.type = "button";
      rs.className = "btn xs";
      rs.textContent = "↻ 再送信";
      rs.onclick = () => resendFromMessage(i, ta.value);
      btnRow.appendChild(rs);
    }
    hdr.appendChild(btnRow);
    card.appendChild(hdr);
    card.appendChild(ta);
    if (Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
      const note = document.createElement("div");
      note.className = "mono muted";
      note.textContent = `tool_calls: ${m.tool_calls.map((tc) => tc.function?.name || "?").join(", ")}`;
      card.appendChild(note);
    }
    list.appendChild(card);
  });
}

async function copyCtxSummary() {
  const v = document.getElementById("ctxSummaryArea")?.value || "";
  await copyTextToClipboard(v, "構造化要約JSON");
}

async function saveCtxSummary() {
  if (!activeSessionId) return;
  const raw = (document.getElementById("ctxSummaryArea")?.value || "").trim();
  let summary = null;
  if (raw) {
    try {
      summary = JSON.parse(raw);
    } catch (e) {
      document.getElementById("ctxStatus").textContent = `JSON構文エラー: ${e.message}`;
      return;
    }
  }
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/summary`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ summary }),
  });
  const d = await r.json();
  if (!r.ok || !d.ok) {
    document.getElementById("ctxStatus").textContent = `保存失敗: ${d.error || r.status}`;
    return;
  }
  await loadContextModal();
  refreshState().catch(() => {});
  appendMsg("info", `🗜 構造化要約を更新しました (v${d.summary_version})`);
}

async function clearCtxSummary() {
  if (!confirm("このセッションの構造化要約 (summary_json) をクリアしますか？")) return;
  document.getElementById("ctxSummaryArea").value = "";
  await saveCtxSummary();
}

async function saveCtxRawJson() {
  if (!activeSessionId) return;
  const raw = (document.getElementById("ctxRawArea")?.value || "").trim();
  let messages;
  try {
    messages = JSON.parse(raw);
    if (!Array.isArray(messages)) throw new Error("配列である必要があります");
  } catch (e) {
    document.getElementById("ctxStatus").textContent = `JSON構文エラー: ${e.message}`;
    return;
  }
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/messages`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ messages }),
  });
  const d = await r.json();
  if (!r.ok || !d.ok) {
    document.getElementById("ctxStatus").textContent = `保存失敗: ${d.error || r.status}`;
    return;
  }
  cachedSessionMessages = d.messages || [];
  await reloadSessionSnapshot(activeSessionId, true);
  await loadContextModal();
  appendMsg("info", `📄 メッセージコンテキスト JSON を保存しました (${cachedSessionMessages.length} 件)`);
}

function mediaUrlForPath(raw) {
  if (window.NineMarkdown && typeof window.NineMarkdown.mediaUrlForPath === "function") {
    const u = window.NineMarkdown.mediaUrlForPath(raw);
    if (u) return u;
  }
  const s = String(raw || "").trim();
  if (!s) return "";
  if (s.startsWith("/") || s.startsWith("data:image/") || /^https?:\/\//i.test(s)) return s;
  return `/api/workspace-media?path=${encodeURIComponent(s)}`;
}

function openImgModal(src, alt) {
  const modal = document.getElementById("imgModal");
  const img = document.getElementById("imgModalSrc");
  const cap = document.getElementById("imgModalCap");
  if (!modal || !img) return;
  img.src = src || "";
  if (cap) cap.textContent = alt || "";
  modal.style.display = "flex";
}

function closeImgModal() {
  const modal = document.getElementById("imgModal");
  if (modal) modal.style.display = "none";
}

window.NineMedia = { open: openImgModal };

function buildMediaGallery(refs, standalone) {
  if (!Array.isArray(refs) || refs.length === 0) return null;
  const wrap = document.createElement("div");
  wrap.className = standalone ? "chat-media-gallery standalone" : "chat-media-gallery";
  refs.forEach((ref) => {
    const url = ref && ref.url;
    if (!url) return;
    const label = (ref && ref.label) || "image";
    const card = document.createElement("div");
    card.className = "chat-media-card";
    const img = document.createElement("img");
    img.src = url;
    img.alt = label;
    img.loading = "lazy";
    img.onclick = () => openImgModal(img.src, img.alt);
    img.onerror = () => {
      card.remove();
      if (!wrap.children.length) wrap.remove();
    };
    card.appendChild(img);
    if (!url.startsWith("data:")) {
      const cap = document.createElement("div");
      cap.className = "chat-media-cap";
      const dl = `${url}${url.includes("?") ? "&" : "?"}download=1`;
      cap.innerHTML = `<span title="${escHtml(label)}">${escHtml(label)}</span><a href="${escHtml(dl)}" title="ダウンロード">⬇</a>`;
      card.appendChild(cap);
    }
    wrap.appendChild(card);
  });
  return wrap.children.length ? wrap : null;
}

function extractBubbleImageRefs(text, extraPaths, existingContainer) {
  const existing = new Set();
  if (existingContainer) {
    existingContainer.querySelectorAll("img").forEach((img) => {
      const s = img.getAttribute("src");
      if (s) existing.add(s);
    });
  }
  const refs = [];
  const seen = new Set(existing);
  const addRef = (url, label, raw) => {
    if (!url || seen.has(url)) return;
    seen.add(url);
    refs.push({ url, label: label || "image", raw: raw || "" });
  };
  (extraPaths || []).forEach((p) => {
    if (!p) return;
    const url = mediaUrlForPath(p);
    const label = String(p).startsWith("data:") ? "添付画像" : String(p).split(/[\\/]/).pop();
    if (url && (url.startsWith("data:") || /\.(?:png|jpe?g|webp|gif)(?:[?#&]|$)/i.test(url) || /\.(?:png|jpe?g|webp|gif)(?:[?#&]|$)/i.test(String(p)))) {
      addRef(url, label, String(p));
    }
  });
  if (text && window.NineMarkdown && typeof window.NineMarkdown.extractImageRefs === "function") {
    for (const r of window.NineMarkdown.extractImageRefs(text, 12)) {
      addRef(r.url, r.label, r.raw);
    }
  }
  return refs;
}

function renderMessageHistory(messages) {
  const log = document.getElementById("chatLog");
  log.innerHTML = "";
  resetAssistantStream(false);
  cachedSessionMessages = Array.isArray(messages) ? messages : [];
  if (cachedSessionMessages.length === 0) {
    const sys = document.createElement("div");
    sys.className = "sys-msg";
    sys.textContent = "新しいスレッドです。アズの依頼を入力してください。";
    log.appendChild(sys);
    return;
  }
  const toolCardsById = new Map();
  cachedSessionMessages.forEach((m, idx) => {
    if (m.role === "user" && (m.content || (Array.isArray(m.image_urls) && m.image_urls.length > 0))) {
      const div = Desk.user(m.content || "", m.timestamp);
      div.dataset.msgIndex = String(idx);
      const uRefs = extractBubbleImageRefs("", m.image_urls || [], div);
      const uGal = buildMediaGallery(uRefs, false);
      if (uGal) div.appendChild(uGal);
      div.appendChild(makeMsgActionBar(idx, "user", cachedSessionMessages));
    } else if (m.role === "assistant") {
      if (m.reasoning_content || m.content) {
        const div = document.createElement("div");
        div.className = "msg assistant";
        Desk.stamp(div, m.timestamp, "セプト");
        div.dataset.msgIndex = String(idx);
        if (m.reasoning_content) {
          const det = document.createElement("details");
          det.innerHTML = `<summary class="muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt muted">${escHtml(m.reasoning_content)}</div>`;
          div.appendChild(det);
        }
        if (m.content) {
          const body = document.createElement("div");
          body.className = "md-body";
          renderMarkdownInto(body, m.content);
          div.appendChild(body);
          const aRefs = extractBubbleImageRefs(m.content, [], body);
          const aGal = buildMediaGallery(aRefs, false);
          if (aGal) div.appendChild(aGal);
        }
        div.appendChild(makeMsgActionBar(idx, "assistant", cachedSessionMessages));
        log.appendChild(div);
      }
      if (Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
        for (const tc of m.tool_calls) {
          const card = document.createElement("details");
          const fn = (tc.function && tc.function.name) || "tool";
          const args = (tc.function && tc.function.arguments) || "";
          populateToolCard(card, {
            badge: "⚙",
            name: fn,
            meta: Desk.time(m.timestamp) + " 呼び出し履歴",
            args,
            open: false,
          });
          if (tc.id) toolCardsById.set(tc.id, { card, name: fn, args });
          log.appendChild(card);
        }
      }
    } else if (m.role === "tool" && m.content) {
      const paired = m.tool_call_id ? toolCardsById.get(m.tool_call_id) : null;
      const tRefs = extractBubbleImageRefs(m.content, [], null);
      const firstImg = tRefs.length > 0 ? tRefs[0].raw || tRefs[0].label : "";
      let targetCard;
      if (paired) {
        populateToolCard(paired.card, {
          badge: "📦",
          name: m.name || paired.name,
          meta: Desk.time(m.timestamp) + " 結果（履歴）",
          args: paired.args,
          outputText: m.content,
          artifactPath: firstImg,
          statusClass: "is-ok",
          open: false,
        });
        targetCard = paired.card;
      } else {
        const card = document.createElement("details");
        populateToolCard(card, {
          badge: "📦",
          name: m.name || "tool",
          meta: Desk.time(m.timestamp) + " 結果（履歴）",
          outputText: m.content,
          artifactPath: firstImg,
          statusClass: "is-ok",
          open: false,
        });
        log.appendChild(card);
        targetCard = card;
      }
      const tGal = buildMediaGallery(tRefs, true);
      if (tGal && targetCard && targetCard.parentElement) {
        targetCard.insertAdjacentElement("afterend", tGal);
      }
    } else if (m.role === "system" && m.content) {
      appendMsg("info", m.content);
    }
  });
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
    if (
      ev.session_id === activeSessionId &&
      ["context_edited", "context_replaced", "summary_edited", "context_resent"].includes(ev.action) &&
      !isTurnActive(activeTurnState)
    ) {
      reloadSessionSnapshot(activeSessionId, true).catch(() => {});
    }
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
    if (["turn_started", "turn_completed", "turn_incomplete", "turn_cancelled", "turn_state_changed"].includes(ev.type)) {
      loadSessions().catch(() => {});
    }
    return;
  }

  const log = document.getElementById("chatLog");
  Desk.observe(ev);
  switch (ev.type) {
    case "turn_started":
      if (ev.session_id && !activeSessionId) activeSessionId = Desk.activate(ev.session_id);
      activeTurnId = ev.turn_id || null;
      resetAssistantStream(true);
      Desk.user(ev.user_input, ev.timestamp);
      updateTurnState("running");
      break;
    case "turn_state_changed":
      if (ev.turn_id) activeTurnId = ev.turn_id;
      updateTurnState(ev.state, ev.detail);
      break;
    case "reasoning_delta":
      ensureAssistantBubble();
      Desk.stamp(curAssistantDiv, ev.timestamp, "セプト");
      curReasonEl.style.display = "block";
      curReasonEl.querySelector(".rtxt").textContent += ev.delta;
      scrollChatIfNearBottom();
      break;
    case "content_delta":
      ensureAssistantBubble();
      Desk.stamp(curAssistantDiv, ev.timestamp, "セプト");
      curRawContent += ev.delta;
      scheduleAssistantRender();
      break;
    case "tool_call_started": {
      resetAssistantStream(true);
      const card = document.createElement("details");
      card.id = `tc-${ev.call_id}`;
      populateToolCard(card, {
        badge: "⏳",
        name: `${ev.name}${ev.risk ? ` [${ev.risk}]` : ""}`,
        meta: Desk.time(ev.timestamp) + " 実行中...",
        args: ev.arguments || "",
        open: false,
      });
      log.appendChild(card);
      scrollChatIfNearBottom(true);
      break;
    }
    case "tool_call_completed": {
      const existing = document.getElementById(`tc-${ev.call_id}`);
      const card = existing && existing.tagName === "DETAILS" ? existing : document.createElement("details");
      const ok = Boolean(ev.output && ev.output.ok);
      const hasArtifact = Boolean(ev.output && ev.output.artifact_path);
      populateToolCard(card, {
        badge: ok ? "✅" : "❌",
        name: ev.name,
        meta: Desk.time(ev.timestamp) + ` ${ev.duration_ms} ms`,
        args: card.dataset.args || "",
        outputText: (ev.output && ev.output.content) || "",
        diff: (ev.output && ev.output.diff) || "",
        artifactPath: (ev.output && ev.output.artifact_path) || "",
        statusClass: ok ? "is-ok" : "is-err",
        open: !ok || hasArtifact,
      });
      if (!card.parentElement) log.appendChild(card);
      const liveArt = (ev.output && ev.output.artifact_path) || "";
      const liveRefs = extractBubbleImageRefs((ev.output && ev.output.content) || "", liveArt ? [liveArt] : [], null);
      const liveGal = buildMediaGallery(liveRefs, true);
      if (liveGal) card.insertAdjacentElement("afterend", liveGal);
      scrollChatIfNearBottom();
      break;
    }
    case "turn_completed": {
      resetAssistantStream(true);
      activeTurnId = null;
      updateTurnState("completed");
      const t = ev.timings || {};
      const tpsLbl = t.timings_present === false ? "tok/s N/A" : `${(t.predicted_per_second || 0).toFixed(1)} tok/s`;
      const acc = t.draft_n > 0 ? ` | DFlash ${((t.draft_n_accepted / t.draft_n) * 100).toFixed(0)}%` : "";
      const doneLine = `完了 (${ev.steps} step | ${tpsLbl} | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms${acc} | ctx ~${ev.estimated_context_tokens} tok)`;
      reloadSessionSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => { appendMsg("info", doneLine); showCompletionActions(); });
      refreshState().catch(() => {});
      loadMemories().catch(() => {});
      loadRag().catch(() => {});
      loadSessions().catch(() => {});
      break;
    }
    case "turn_incomplete": {
      resetAssistantStream(true);
      activeTurnId = null;
      updateTurnState("incomplete_response", ev.finish_reason || "incomplete");
      const t = ev.timings || {};
      const tpsLbl = t.timings_present ? `${(t.predicted_per_second || 0).toFixed(1)} tok/s` : "tok/s N/A";
      const fin = ev.finish_reason || "none";
      const warnLine = `⚠ 応答未完了 (${ev.reason} | finish=${fin} | ${ev.steps} step | ${tpsLbl} | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms)`;
      reloadSessionSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => appendMsg("err", warnLine));
      refreshState().catch(() => {});
      loadSessions().catch(() => {});
      break;
    }
    case "turn_cancelled":
      resetAssistantStream(true);
      activeTurnId = null;
      updateTurnState("cancelled");
      reloadSessionSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => appendMsg("info", `⏹ ターン中断: ${ev.reason || "cancelled"}`));
      refreshState().catch(() => {});
      loadSessions().catch(() => {});
      break;
    case "info":
      appendMsg("info", ev.message);
      refreshState().catch(() => {});
      break;
    case "error":
      resetAssistantStream(true);
      activeTurnId = null;
      updateTurnState("failed");
      appendMsg("err", ev.message);
      break;
  }
}

let pendingAttachments = [];

function fmtAttachSize(n) {
  if (!n || n < 1024) return `${n || 0} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}

function readFileAsBase64(file) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => {
      const s = String(r.result || "");
      const idx = s.indexOf(",");
      resolve(idx >= 0 ? s.slice(idx + 1) : s);
    };
    r.onerror = () => reject(r.error || new Error("File read error"));
    r.readAsDataURL(file);
  });
}

function renderAttachBar() {
  const bar = document.getElementById("attachBar");
  if (!bar) return;
  if (!pendingAttachments.length) {
    bar.style.display = "none";
    bar.innerHTML = "";
    return;
  }
  bar.style.display = "flex";
  bar.innerHTML = "";
  pendingAttachments.forEach((item, idx) => {
    const att = item.attachment;
    const chip = document.createElement("div");
    chip.className = "attach-chip";
    if (att.image_data_url) {
      const im = document.createElement("img");
      im.src = att.image_data_url;
      im.alt = att.filename;
      chip.appendChild(im);
    } else {
      const ico = document.createElement("span");
      ico.textContent = att.kind === "pdf" ? "📕" : att.kind === "table" ? "📊" : att.kind === "model3d" ? "🧊" : "📄";
      chip.appendChild(ico);
    }
    const label = document.createElement("span");
    label.textContent = `${att.filename} (${fmtAttachSize(att.size_bytes)})`;
    chip.appendChild(label);

    const bAna = document.createElement("button");
    bAna.className = "btn xs sec";
    bAna.type = "button";
    bAna.textContent = "解析";
    bAna.onclick = () => {
      const clean = { ...(item.analysis || {}) };
      delete clean.image_data_url;
      appendMsg("info", `📎 ファイル解析: ${att.filename}\n${JSON.stringify(clean, null, 2).slice(0, 2000)}`);
    };
    chip.appendChild(bAna);

    const bLearn = document.createElement("button");
    bLearn.className = "btn xs ok";
    bLearn.type = "button";
    bLearn.textContent = att.learned_doc_id ? "登録済" : "知識登録";
    bLearn.title = "知識ベースへ全文/構造登録（モデル重みは更新しません）";
    bLearn.disabled = Boolean(att.learned_doc_id);
    bLearn.onclick = () => learnAttachedItem(idx);
    chip.appendChild(bLearn);

    const bRm = document.createElement("button");
    bRm.className = "btn xs bad";
    bRm.type = "button";
    bRm.textContent = "✕";
    bRm.onclick = () => { pendingAttachments.splice(idx, 1); renderAttachBar(); };
    chip.appendChild(bRm);
    bar.appendChild(chip);
  });
}

async function handleAttachFiles(fileList) {
  const owner = pendingAttachments;
  if (!activeSessionId) return Desk.status("接続後に添付してください。");
  Desk.upload(owner, 1);
  try {
    const files = Array.from(fileList || []);
    for (const f of files) {
      try {
        const b64 = await readFileAsBase64(f);
        const res = await apiFetch("/api/files/upload", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ filename: f.name, content_base64: b64, mime_type: f.type || undefined }),
        }).then((r) => r.json());
        if (!res.ok) {
          appendMsg("err", `添付失敗 (${f.name}): ${res.error || "unknown"}`);
          continue;
        }
        owner.push({ attachment: res.attachment, analysis: res.analysis });
      } catch (e) {
        appendMsg("err", `添付失敗 (${f.name}): ${e.message || e}`);
      }
    }
  } finally { Desk.upload(owner, -1); }
  renderAttachBar();
}

async function learnAttachedItem(idx) {
  const item = pendingAttachments[idx];
  if (!item?.attachment?.saved_name) return;
  const collection = document.getElementById("ragIngestCol")?.value.trim() || "default";
  const res = await apiFetch("/api/files/learn", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ upload_name: item.attachment.saved_name, collection }),
  }).then((r) => r.json());
  if (!res.ok) {
    appendMsg("err", `知識登録エラー: ${res.error || "unknown"}`);
    return;
  }
  item.attachment.learned_doc_id = res.learned.doc_id;
  renderAttachBar();
  appendMsg("info", `📚 知識登録完了 (${res.learned.status}, 重み未変更): ${item.attachment.filename} → ${res.learned.chunk_count} チャンク (col=${res.learned.collection})`);
  loadRag();
}

async function learnRagUploadedFiles(fileList) {
  const files = Array.from(fileList || []);
  const collection = document.getElementById("ragIngestCol")?.value.trim() || "default";
  for (const f of files) {
    try {
      const b64 = await readFileAsBase64(f);
      const res = await apiFetch("/api/files/upload", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ filename: f.name, content_base64: b64, mime_type: f.type || undefined, learn: true, collection }),
      }).then((r) => r.json());
      if (!res.ok) {
        appendMsg("err", `知識登録エラー (${f.name}): ${res.error || "unknown"}`);
      } else if (res.learned) {
        appendMsg("info", `📚 知識登録完了 (${res.learned.status}, 重み未変更): ${f.name} → ${res.learned.chunk_count} chunks`);
      } else {
        appendMsg("info", `📎 保存・解析完了 (${f.name}): ${res.analysis?.summary || "テキスト抽出対象外"}`);
      }
    } catch (e) {
      appendMsg("err", `知識登録エラー (${f.name}): ${e.message || e}`);
    }
  }
  loadRag();
}

function sendMessage() {
  Desk.send();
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

function openKillModal() {
  const m = document.getElementById("killModal");
  if (m) m.style.display = "flex";
}

function closeKillModal() {
  const m = document.getElementById("killModal");
  if (m) m.style.display = "none";
}

async function triggerEmergencyCancelAll() {
  closeKillModal();
  try {
    const res = await apiFetch("/api/system/cancel-all", { method: "POST" }).then((r) => r.json());
    appendMsg("info", `⏹ 緊急全中断を実行しました（中断対象ターン: ${res.cancelled_turns ?? 0} 件）`);
  } catch (e) {
    appendMsg("err", `全中断失敗: ${e.message || e}`);
  }
}

async function triggerKillSwitch(mode) {
  closeKillModal();
  try {
    const res = await apiFetch("/api/system/shutdown", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mode }),
    }).then((r) => r.json());
    if (ws) { try { ws.close(); } catch {} }
    const ov = document.getElementById("killedOverlay");
    const msg = document.getElementById("killedOverlayMsg");
    if (msg) {
      msg.textContent = mode === "all"
        ? `NINE-Agent と NINE-Core へ停止シグナルを送信しました（Core送信=${res.core_shutdown_sent ? "OK" : "未接続"}）。再開するには Start-NINE-All.bat を実行してください。`
        : "NINE-Agent を停止しました。再開するには Start-NINE-All.bat または NINE-Agent-Web.bat を実行してください。";
    }
    if (ov) ov.style.display = "flex";
  } catch (e) {
    appendMsg("err", `キルスイッチ失敗: ${e.message || e}`);
  }
}

function sendQuick(text) {
  Desk.insert(text);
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
  // M1: relaxing the approval mode is a two-step gate on the server.
  // First POST registers a pending request (409); only after the
  // user confirms here do we send the single-use token back.
  const sel = document.getElementById("modeSel");
  const post = (body) =>
    apiFetch("/api/mode", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  try {
    let r = await post({ mode, client_id: clientId });
    let data = await r.json().catch(() => ({}));
    if (r.status === 409 && data.confirmation_required) {
      const ok = confirm(
        `承認モードを ${data.from} から ${data.to} へ緩和します。\n` +
          `緩和すると人間の確認なしに実行されるツールが増えます。適用しますか？`
      );
      if (!ok) {
        await apiFetch("/api/mode/reject", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ request_id: data.request_id, client_id: clientId }),
        }).catch(() => {});
        if (sel && data.approval_mode) sel.value = data.approval_mode;
        appendMsg("info", "承認モードの緩和を取り消しました");
        return;
      }
      r = await post({ mode, confirm_token: data.request_id, client_id: clientId });
      data = await r.json().catch(() => ({}));
    }
    if (r.ok) {
      appendMsg("info", `承認モードを ${data.approval_mode} に変更しました`);
    } else {
      if (sel && data.approval_mode) sel.value = data.approval_mode;
      appendMsg("err", `承認モード変更に失敗: ${data.error || r.status}`);
    }
  } catch (e) {
    appendMsg("err", `承認モード変更に失敗: ${e.message || e}`);
  } finally {
    refreshState();
  }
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
  const pane = btn ? btn.closest(".pane") : null;
  const tabs = pane ? pane.querySelectorAll(".ptab") : document.querySelectorAll(".left-pane .ptab");
  const bodies = pane ? pane.querySelectorAll(".pane-body") : document.querySelectorAll(".left-pane .pane-body");
  tabs.forEach((b) => { b.classList.remove("active"); b.setAttribute("aria-selected", "false"); });
  bodies.forEach((p) => p.classList.remove("active"));
  if (btn) { btn.classList.add("active"); btn.setAttribute("aria-selected", "true"); }
  const body = document.getElementById(`left-${tab}`);
  if (body) body.classList.add("active");
  if (tab === "sessions") loadSessions();
  if (tab === "tools") loadTools();
}

function switchRightPane(tab, btn) {
  const pane = btn ? btn.closest(".pane") : null;
  const tabs = pane ? pane.querySelectorAll(".ptab") : document.querySelectorAll(".right-pane .ptab");
  const bodies = pane ? pane.querySelectorAll(".pane-body") : document.querySelectorAll(".right-pane .pane-body");
  tabs.forEach((b) => { b.classList.remove("active"); b.setAttribute("aria-selected", "false"); });
  bodies.forEach((p) => p.classList.remove("active"));
  if (btn) { btn.classList.add("active"); btn.setAttribute("aria-selected", "true"); }
  const body = document.getElementById(`rp-${tab}`);
  if (body) body.classList.add("active");
  if (tab === "memory") loadMemories().catch(() => {});
  if (tab === "rag") loadRag().catch(() => {});
  if (tab === "hive") loadHiveStatus().catch(() => {});
  if (tab === "engine") refreshState().catch(() => {});
}

async function resumeSession(id) {
  const sid = id || activeSessionId;
  if (!sid || isTurnActive(activeTurnState)) return;
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(sid)}/resume`, { method: "POST" }).then((x) => x.json()).catch(() => ({ ok: false }));
  if (r.ok) {
    activeSessionId = Desk.activate(r.session?.id || sid);
    if (typeof r.latest_seq === "number" && r.latest_seq > lastSeq) lastSeq = r.latest_seq;
    if (Array.isArray(r.messages)) renderMessageHistory(r.messages);
    updateTurnState("idle");
    appendMsg("info", `↻ セッション ${activeSessionId} を再開しました。`);
    loadSessions().catch(() => {});
  } else {
    appendMsg("error", `再開に失敗しました: ${r.error || "不明なエラー"}`);
  }
}

function showCompletionActions() {
  const log = document.getElementById("chatLog");
  if (!log || !activeSessionId) return;
  document.querySelectorAll(".completion-actions").forEach((el) => el.remove());
  const bar = document.createElement("div");
  bar.className = "completion-actions";
  bar.innerHTML = `<span class="muted">完了</span> <button class="btn sm sec" type="button" onclick="resumeSession()">↻ 再開</button>`;
  log.appendChild(bar);
  log.scrollTop = log.scrollHeight;
}

async function loadFiles(dir) {
  const data = await apiFetch(`/api/files?path=${encodeURIComponent(dir)}`).then((r) => r.json());
  document.getElementById("curDir").textContent = data.dir || ".";
  const list = document.getElementById("fileList");
  list.innerHTML = (data.entries || []).map((e) => {
    const safePath = escJsStr(e.path);
    const fn = e.is_dir ? `loadFiles('${safePath}')` : `previewFile('${safePath}')`;
    return `<div class="item mono" data-file-path="${escHtml(e.path)}" onclick="${fn}">${e.is_dir ? "📁" : "📄"} ${escHtml(e.name)}</div>`;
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
  list.innerHTML = Desk.threads(data).map((s) => {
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
  if (!activeSessionId && data.active) activeSessionId = Desk.activate(data.active);
  renderSessionList(data);
  return data;
}

async function newSession() {
  const dest = Desk.channel();
  const r = await apiFetch("/api/sessions", { method: "POST" }).then((x) => x.json());
  if (r.ok) {
    Desk.place(r.session_id, dest);
    activeSessionId = Desk.activate(r.session_id);
    activeTurnId = null;
    updateTurnState("idle");
    hidePersistBanner();
    resetAssistantStream(false);
    document.getElementById("chatLog").innerHTML = "";
    appendMsg("info", `新しいセッションを開始しました (${r.session_id})`);
    await loadSessions();
    refreshState();
  }
}

async function reloadSessionSnapshot(id, renderMessages) {
  if (!id) return false;
  const origin = activeSessionId;
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}`).then((x) => x.json());
  if (!r.ok || origin !== activeSessionId) return false;
  activeSessionId = Desk.activate(r.session_id);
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
  if (!confirm("このスレッドと下書き・ノートを削除しますか？")) return;
  const r = await apiFetch(`/api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }).then((x) => x.json());
  if (r.ok) {
    Desk.forget(id);
    if (id === activeSessionId) {
      activeSessionId = Desk.activate(r.active || null);
      if (activeSessionId) {
        await reloadSessionSnapshot(activeSessionId, true);
      } else {
        resetAssistantStream(false);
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
  Desk.citations(document.getElementById("memList"), data.memories || [], "記憶");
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

async function loadRag() {
  const qEl = document.getElementById("ragSearch");
  const colEl = document.getElementById("ragColSel");
  const listEl = document.getElementById("ragList");
  const pillEl = document.getElementById("ragCountPill");
  if (!listEl) return;
  const q = qEl ? qEl.value.trim() : "";
  const col = colEl ? colEl.value : "";
  const params = new URLSearchParams();
  if (q) params.set("q", q);
  if (col) params.set("collection", col);
  const data = await apiFetch(`/api/rag?${params.toString()}`).then((r) => r.json());
  if (!data.ok) return;

  const st = data.stats || { document_count: 0, chunk_count: 0, collections: [] };
  if (pillEl) {
    pillEl.textContent = `${st.document_count} docs / ${st.chunk_count} ch`;
    pillEl.className = st.document_count > 0 ? "pill ok" : "pill muted";
  }
  if (colEl) {
    const prev = colEl.value;
    colEl.innerHTML = `<option value="">全コレクション</option>` + (st.collections || []).map((c) =>
      `<option value="${escHtml(c.collection)}">${escHtml(c.collection)} (${c.document_count})</option>`
    ).join("");
    colEl.value = prev;
  }

  if (q) {
    listEl.innerHTML = (data.hits || []).map((h) => {
      const ico = h.source_type === "web" ? "🌐" : h.source_type === "local_file" ? "📁" : "📝";
      return `<div class="item">
        <div class="row-sm">
          <b>${ico} ${escHtml(h.title)}</b>
          <span class="pill ok">${Number(h.score || 0).toFixed(2)}</span>
        </div>
        <div class="mono muted">${escHtml(h.collection)} • ${escHtml(h.source_uri)}</div>
        <div class="muted" style="margin-top:3px;">${escHtml((h.content || "").slice(0, 180))}</div>
      </div>`;
    }).join("") || `<div class="muted">該当する RAG チャンクがありません</div>`;
    Desk.citations(listEl, data.hits || [], "RAG");
  } else {
    listEl.innerHTML = (data.documents || []).map((d) => {
      const ico = d.source_type === "web" ? "🌐" : d.source_type === "local_file" ? "📁" : "📝";
      return `<div class="item">
        <div class="row-sm">
          <b style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${ico} ${escHtml(d.title)}</b>
          <button class="btn xs bad" onclick="delRagDoc(${Number(d.id)})">×</button>
        </div>
        <div class="mono muted">${escHtml(d.collection)} • ${escHtml(d.chunk_count)}ch • ${escHtml(d.source_uri)}</div>
      </div>`;
    }).join("") || `<div class="muted">RAG 未登録（チャットで調査指示するか上から取込）</div>`;
  }
}

async function ingestRagLocal() {
  const path = document.getElementById("ragLocalPath").value.trim();
  const collection = document.getElementById("ragIngestCol").value.trim() || "default";
  if (!path) return;
  appendMsg("info", `📁 ローカルを RAG へ取込中: ${path} (collection=${collection})`);
  const res = await apiFetch("/api/rag/ingest/local", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path, collection }),
  }).then((r) => r.json());
  if (!res.ok) {
    appendMsg("err", `RAG 取込エラー: ${res.error || "unknown"}`);
    return;
  }
  const rep = res.report || {};
  appendMsg("info", `📚 RAG ローカル取込完了 (${rep.collection}): 新規 ${rep.created} / 更新 ${rep.updated} / 変更なし ${rep.unchanged} (${rep.total_chunks} chunks)`);
  loadRag();
}

async function ingestRagWeb() {
  const url = document.getElementById("ragWebUrl").value.trim();
  const collection = document.getElementById("ragIngestCol").value.trim() || "default";
  const follow_links = Boolean(document.getElementById("ragWebFollow").checked);
  if (!url) return;
  appendMsg("info", `🌐 Web ページを RAG へ取込中: ${url}`);
  const res = await apiFetch("/api/rag/ingest/web", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ url, collection, follow_links, max_pages: follow_links ? 5 : 1 }),
  }).then((r) => r.json());
  if (!res.ok) {
    appendMsg("err", `RAG Web 取込エラー: ${res.error || "unknown"}`);
    return;
  }
  const rep = res.report || {};
  appendMsg("info", `📚 RAG Web 取込完了 (${rep.collection}): 新規 ${rep.created} / 更新 ${rep.updated} / 失敗 ${rep.failed} (${rep.total_chunks} chunks)`);
  document.getElementById("ragWebUrl").value = "";
  loadRag();
}

async function addRagNote() {
  const title = document.getElementById("ragNoteTitle").value.trim();
  const content = document.getElementById("ragNoteContent").value.trim();
  const collection = document.getElementById("ragIngestCol").value.trim() || "default";
  if (!title || !content) return;
  const res = await apiFetch("/api/rag/note", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ title, content, collection }),
  }).then((r) => r.json());
  if (!res.ok) {
    appendMsg("err", `RAG メモ登録エラー: ${res.error || "unknown"}`);
    return;
  }
  document.getElementById("ragNoteTitle").value = "";
  document.getElementById("ragNoteContent").value = "";
  loadRag();
}

async function delRagDoc(id) {
  await apiFetch(`/api/rag/doc/${id}`, { method: "DELETE" });
  loadRag();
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
  const requested = activeSessionId;
  let st;
  try {
    const q = activeSessionId ? `?session_id=${encodeURIComponent(activeSessionId)}` : "";
    st = await apiFetch(`/api/state${q}`).then((r) => r.json());
  } catch {
    return;
  }
  if (requested !== activeSessionId || (requested && requested !== st.session_id)) return;
  Desk.hostState(st);
  const usagePct = st.budget ? ` (${Math.round((st.budget.usage_ratio || 0) * 100)}%)` : "";
  document.getElementById("wsPath").textContent =
    `Workspace: ${st.workspace} | Ctx ~${st.estimated_context_tokens} tok${usagePct} | ${st.tool_count} tools`;
  if (!activeSessionId && st.session_id) activeSessionId = Desk.activate(st.session_id);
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
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing && Desk.submitKey(e)) {
    e.preventDefault();
    sendMessage();
  }
});
document.getElementById("promptInput").addEventListener("paste", (e) => {
  const items = Array.from(e.clipboardData?.items || []);
  const files = items.filter((it) => it.kind === "file").map((it) => it.getAsFile()).filter(Boolean);
  if (files.length) handleAttachFiles(files);
});
const centerPaneEl = document.querySelector(".center-pane");
if (centerPaneEl) {
  centerPaneEl.addEventListener("dragover", (e) => { e.preventDefault(); centerPaneEl.classList.add("drop-active"); });
  centerPaneEl.addEventListener("dragleave", () => centerPaneEl.classList.remove("drop-active"));
  centerPaneEl.addEventListener("drop", (e) => {
    e.preventDefault();
    centerPaneEl.classList.remove("drop-active");
    if (e.dataTransfer?.files?.length) handleAttachFiles(e.dataTransfer.files);
  });
}

async function bootDesktop() {
  await refreshState();
  connectWs();
  showLeft("sessions", document.querySelectorAll(".left-pane .ptab")[1]);
  loadFiles(".").catch(() => {});
  loadMemories().catch(() => {});
  loadRag().catch(() => {});
}

// Desktop boot follows the workspace controls in the embedded script.
setInterval(() => { if (!authRequired) refreshState().catch(() => {}); }, 4000);
setInterval(() => { if (allPendingApprovals.size > 0) renderDesktopApprovals(); }, 1000);
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible" && !authRequired) {
    syncDesktopApprovals().catch(() => {});
  }
});


// ---------- Sept v1.0 Managers (Skills / Experiences / Capabilities / Memory Conflicts) ----------

async function loadSkills() {
  const el = document.getElementById("skillList");
  if (!el) return;
  try {
    const d = await apiFetch("/api/skills").then((r) => r.json());
    el.innerHTML = (d.skills || []).map((s) => {
      const safeId = escJsStr(s.id);
      const badgeCls = s.lifecycle === "active" ? "ok" : "muted";
      return `<div class="item">
        <div class="row-sm">
          <b>${escHtml(s.name)} <span class="mono muted">v${escHtml(s.version)}</span></b>
          <span class="pill ${badgeCls}">${escHtml(s.lifecycle)}</span>
        </div>
        <div class="muted">${escHtml(s.description)} (ok=${Number(s.success_count)} / fail=${Number(s.failure_count)})</div>
        <div class="row-sm" style="margin-top:4px;gap:4px;">
          <button class="btn xs sec" type="button" onclick="validateSkillUi('${safeId}')">検証</button>
          <button class="btn xs ok" type="button" onclick="activateSkillUi('${safeId}')">有効化</button>
          <button class="btn xs bad" type="button" onclick="deprecateSkillUi('${safeId}')">非推奨</button>
        </div>
      </div>`;
    }).join("") || `<div class="muted">登録スキルなし (skills/)</div>`;
  } catch (e) {
    el.innerHTML = `<div class="muted">取得エラー: ${escHtml(e.message || e)}</div>`;
  }
}

async function validateSkillUi(id) {
  const r = await apiFetch(`/api/skills/${encodeURIComponent(id)}/validate`, { method: "POST" }).then((x) => x.json());
  appendMsg(r.valid ? "info" : "err", `スキル検証 (${id}): ${r.valid ? "PASS" : JSON.stringify(r.errors || r.error)}`);
  loadSkills();
}

async function activateSkillUi(id) {
  const r = await apiFetch(`/api/skills/${encodeURIComponent(id)}/activate`, { method: "POST" }).then((x) => x.json());
  appendMsg(r.error ? "err" : "info", r.error ? `有効化失敗 (${id}): ${r.error}` : `スキル '${id}' を有効化しました`);
  loadSkills();
}

async function deprecateSkillUi(id) {
  await apiFetch(`/api/skills/${encodeURIComponent(id)}/deprecate`, { method: "POST" });
  loadSkills();
}

async function loadExperiences() {
  const el = document.getElementById("expList");
  if (!el) return;
  try {
    const d = await apiFetch("/api/experiences").then((r) => r.json());
    el.innerHTML = (d.experiences || []).map((it) => {
      const e = it.experience;
      return `<div class="item">
        <div class="row-sm">
          <b>#${Number(e.id)} ${escHtml(e.task)}</b>
          <span class="pill ${e.status === "verified" ? "ok" : "muted"}">${escHtml(e.status)}</span>
        </div>
        <div class="muted">rep=${Number(e.repeat_count)} | fix: ${escHtml((e.fix || e.result || "").slice(0, 120))}</div>
      </div>`;
    }).join("") || `<div class="muted">経験記録なし</div>`;
  } catch (e) {
    el.innerHTML = `<div class="muted">取得エラー: ${escHtml(e.message || e)}</div>`;
  }
}

async function loadSeptExtras() {
  const capEl = document.getElementById("septCapBox");
  const cfEl = document.getElementById("memConflictBox");
  try {
    const [cap, cf] = await Promise.all([
      apiFetch("/api/capabilities").then((r) => r.json()),
      apiFetch("/api/memory/conflicts").then((r) => r.json()),
    ]);
    if (capEl) {
      const c = cap.core || {};
      capEl.innerHTML = `Embed: <b>${c.embeddings_available ? `${escHtml(c.embeddings_model || "ready")} (${escHtml(c.embeddings_device || "auto")})` : "OFF"}</b><br/>Vision: ${c.vision_active ? "ACTIVE" : (c.vision_mmproj_on_disk ? "mmproj on disk" : "OFF")} | Blender: ${cap.blender_available ? "OK" : "OFF"} | Tools: ${Number(cap.tool_count || 0)}`;
    }
    if (cfEl) {
      const arr = cf.conflicts || [];
      cfEl.innerHTML = arr.map((x) =>
        `<div class="item muted">[${escHtml(x.kind)}] ${escHtml(x.title)}</div>`
      ).join("") || `<div class="muted">矛盾・競合なし</div>`;
    }
  } catch {}
  loadSkills();
  loadExperiences();
  loadSearchStatus();
  loadIntegrationsStatus();
  loadHiveStatus();
}

async function loadIntegrationsStatus() {
  const box = document.getElementById("integrationsBox");
  if (!box) return;
  try {
    const d = await apiFetch("/api/integrations/status").then((r) => r.json());
    const srvs = Object.entries(d.mcp?.servers || {}).map(([name, h]) => {
      const cls = !h.enabled ? "muted" : (h.state === "connected" ? "ok" : (h.state === "degraded" || h.state === "disconnected" ? "bad" : "warn"));
      const err = h.last_error ? ` (${escHtml(String(h.last_error).slice(0, 80))})` : "";
      return `<div class="item"><div class="row-sm"><b>${escHtml(name)}</b><span class="pill ${cls}">${escHtml(h.enabled ? h.state : "disabled")}</span></div><div class="mono muted">${escHtml(h.transport)} | ns=${escHtml(h.namespace)} | tools=${Number(h.tool_count || 0)}${err}</div></div>`;
    }).join("");
    const eds = (d.unity?.editors || []).map((e) => escHtml(e.version)).join(", ") || "none";
    const vis = d.vision?.vlm_active ? "VLM ACTIVE" : (d.vision?.mmproj_on_disk ? "OFF (mmproj ready; mechanical OK)" : "OFF (mechanical OK)");
    box.innerHTML = `<div class="muted" style="margin-bottom:4px;">Unity: <b>${eds}</b> | VCC(RO): ${Number(d.unity?.vcc_project_count || 0)}<br/>Blender: ${d.blender?.available ? "OK" : "OFF"} | Vision: ${vis}<br/>OSC: ${d.osc?.disabled ? "DISABLED" : "127.0.0.1:9000 (loopback)"} | Tools: ${Number(d.tool_count || 0)} | Active Skills: ${Number(d.skills_active || 0)}/${Number(d.skills_total || 0)}</div>${srvs}`;
  } catch (e) {
    box.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function loadSearchStatus() {
  const sumEl = document.getElementById("searchStatusSummary");
  const listEl = document.getElementById("searchStatusList");
  if (!listEl) return;
  try {
    const d = await apiFetch("/api/search/status").then((r) => r.json());
    if (sumEl) {
      const fb = d.fallback_active ? " | ⚠ フォールバック稼働中" : "";
      sumEl.textContent = `有効: ${d.configured_count || 0} / 正常: ${d.healthy_count || 0}${fb}`;
    }
    listEl.innerHTML = (d.providers || []).map((p) => {
      const stCls = !p.configured ? "muted" : (p.circuit_state === "open" ? "bad" : (p.circuit_state === "half_open" ? "warn" : "ok"));
      const stLbl = !p.configured ? "未設定" : (p.circuit_state === "open" ? "遮断中" : (p.circuit_state === "half_open" ? "再試行待" : "待機/正常"));
      const lat = p.last_latency_ms != null ? `${p.last_latency_ms}ms` : "-";
      const okAt = p.last_success_at ? String(p.last_success_at).slice(11, 19) : "-";
      const errHtml = p.last_error_kind
        ? `<div class="muted" style="color:var(--bad);word-break:break-word;">${escHtml(p.last_error_kind)}: ${escHtml((p.last_error_message || "").slice(0, 120))}</div>`
        : "";
      return `<div class="item">
        <div class="row-sm">
          <b>${escHtml(p.display_name)}</b>
          <span class="pill ${stCls}">${escHtml(stLbl)}</span>
        </div>
        <div class="mono muted">${escHtml(p.cost_tier)} | 最終成功:${escHtml(okAt)} | ${escHtml(lat)} | 件数:${Number(p.last_result_count || 0)} | req=${Number(p.total_requests || 0)}</div>
        ${errHtml}
      </div>`;
    }).join("") || `<div class="muted">プロバイダ情報なし</div>`;
  } catch (e) {
    if (sumEl) sumEl.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function loadHiveStatus() {
  const box = document.getElementById("hiveStatusBox");
  const sel = document.getElementById("hiveModeSelect");
  if (!box) return;
  try {
    const d = await apiFetch("/api/hive/status").then((r) => r.json());
    if (sel && d.active_mode) sel.value = d.active_mode;
    const sc = d.scheduler || {};
    const teamsHtml = (d.teams || []).slice(0, 4).map((t) => {
      const tid = escHtml(t.team_id);
      const cls = t.state === "completed" ? "ok" : (t.state === "failed" || t.state === "cancelled" ? "bad" : "warn");
      const btns = (t.state === "running" || t.state === "paused")
        ? `<button class="btn xs sec" type="button" onclick="hiveTeamAct('${tid}','${t.state === "paused" ? "resume" : "pause"}')">${t.state === "paused" ? "再開" : "一時停止"}</button> <button class="btn xs bad" type="button" onclick="hiveTeamAct('${tid}','cancel')">中止</button>`
        : "";
      return `<div class="item"><div class="row-sm"><b>${tid}</b><span class="pill ${cls}">${escHtml(t.state)}</span></div><div class="mono muted">${escHtml(t.mode)} | task ${Number(t.tasks_done||0)}/${Number(t.tasks_total||0)} | ag=${Number(t.spawned_agents||0)} | tok=${Number(t.total_tokens||0)}</div><div class="muted" style="margin:2px 0;">${escHtml(String(t.goal||"").slice(0,80))}</div><div><button class="btn xs sec" type="button" onclick="loadHiveTeamDetail('${tid}')">詳細</button> ${btns}</div></div>`;
    }).join("") || `<div class="muted">実行履歴なし（singleはサブエージェント0）</div>`;
    box.innerHTML = `<div class="muted" style="margin-bottom:4px;">slots=${Number(d.parallel_slots||1)} | queue=${Number(sc.queue_depth||0)} (peak ${Number(sc.peak_queue_depth||0)}) | granted=${Number(sc.total_granted||0)} | active=${Number(d.active_teams||0)}</div>${teamsHtml}<div id="hiveDetailBox" style="margin-top:4px;"></div>`;
  } catch (e) {
    box.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function setHiveMode(mode) {
  try {
    await apiFetch("/api/hive/mode", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ mode }) });
    loadHiveStatus();
  } catch (e) { alert(`モード変更失敗: ${e.message || e}`); }
}

async function runHiveGoal() {
  const inp = document.getElementById("hiveGoalInput");
  const sel = document.getElementById("hiveModeSelect");
  const goal = (inp?.value || "").trim();
  if (!goal) return;
  try {
    await apiFetch("/api/hive/teams/run", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ goal, mode: sel?.value || "auto" }) });
    if (inp) inp.value = "";
    setTimeout(loadHiveStatus, 300);
  } catch (e) { alert(`HIVE実行失敗: ${e.message || e}`); }
}

async function hiveTeamAct(teamId, action) {
  try {
    await apiFetch(`/api/hive/teams/${encodeURIComponent(teamId)}/${action}`, { method: "POST" });
    loadHiveStatus();
  } catch (e) { alert(`操作失敗: ${e.message || e}`); }
}

async function hiveAgentStop(agentId) {
  try {
    await apiFetch(`/api/hive/agents/${encodeURIComponent(agentId)}/stop`, { method: "POST" });
    loadHiveStatus();
  } catch (e) { alert(`停止失敗: ${e.message || e}`); }
}

async function hiveTaskRetry(teamId, taskId) {
  try {
    await apiFetch(`/api/hive/tasks/${encodeURIComponent(teamId)}/${encodeURIComponent(taskId)}/retry`, { method: "POST" });
    loadHiveTeamDetail(teamId);
  } catch (e) { alert(`再試行失敗: ${e.message || e}`); }
}

async function loadHiveTeamDetail(teamId) {
  const det = document.getElementById("hiveDetailBox");
  if (!det) return;
  try {
    const d = await apiFetch(`/api/hive/teams/${encodeURIComponent(teamId)}`).then((r) => r.json());
    const tasks = Object.values(d.dag?.tasks || {}).map((t) => {
      const retryBtn = (t.status === "failed" || t.status === "cancelled") ? ` <button class="btn xs sec" type="button" onclick="hiveTaskRetry('${escHtml(teamId)}','${escHtml(t.task_id)}')">再試行</button>` : "";
      return `<div class="mono muted">• ${escHtml(t.task_id)} [${escHtml(t.assigned_role)}] ${escHtml(t.status)} (r=${Number(t.retry_count||0)})${retryBtn}</div>`;
    }).join("");
    const ags = (d.agents || []).map((a) => {
      const stopBtn = (a.state !== "completed" && a.state !== "failed" && a.state !== "cancelled") ? ` <button class="btn xs bad" type="button" onclick="hiveAgentStop('${escHtml(a.agent_id)}')">停止</button>` : "";
      return `<div class="mono muted">◦ ${escHtml(a.agent_id)} ${escHtml(a.state)} tok=${Number(a.tokens_consumed||0)} wait=${Number(a.inference_wait_ms||0)}ms${stopBtn}</div>`;
    }).join("");
    const arts = (d.artifacts || []).map((a) => `<div class="mono muted">◆ ${escHtml(a.artifact_id)} v${Number(a.version||1)} [${escHtml(a.verification_status)}]</div>`).join("");
    det.innerHTML = `<div class="item"><b>DAG / Agents / Artifacts (${escHtml(teamId)})</b>${tasks}${ags}${arts}</div>`;
  } catch (e) {
    det.textContent = `詳細エラー: ${e.message || e}`;
  }
}

setTimeout(() => { if (!authRequired) loadSeptExtras(); }, 1500);

// --- Path context menu: right-click a file path -> open in Explorer ---
const PATH_RE = /(?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|\/)[^\s"'`<>|]+|(?:[\w.\-]+[\\/])+\w+\.[A-Za-z0-9]{1,10}/g;
function detectPathAtPoint(x, y) {
  const el = document.elementFromPoint(x, y);
  if (!el) return null;
  const marked = el.closest("[data-file-path]");
  if (marked) return marked.getAttribute("data-file-path");
  const range = document.caretRangeFromPoint ? document.caretRangeFromPoint(x, y) : null;
  if (range && range.startContainer.nodeType === 3) {
    const text = range.startContainer.textContent || "";
    const offset = range.startOffset;
    PATH_RE.lastIndex = 0;
    let m;
    while ((m = PATH_RE.exec(text)) !== null) {
      if (offset >= m.index && offset <= m.index + m[0].length) {
        return m[0].replace(/[),.;:!?。、」』）\]】]+$/, "");
      }
    }
  }
  return null;
}
async function openPathInExplorer(path) {
  try {
    const r = await apiFetch("/api/files/open", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    }).then((x) => x.json());
    if (!r.ok) appendMsg("error", `エクスプローラーで開けませんでした: ${r.error || "不明なエラー"}`);
  } catch (e) {
    appendMsg("error", `エクスプローラーで開けませんでした: ${e.message || e}`);
  }
}
function closePathMenu() {
  document.querySelectorAll(".path-menu").forEach((el) => el.remove());
}
document.addEventListener("contextmenu", (ev) => {
  const path = detectPathAtPoint(ev.clientX, ev.clientY);
  if (!path) return;
  ev.preventDefault();
  closePathMenu();
  const menu = document.createElement("div");
  menu.className = "path-menu";
  menu.innerHTML = `<button type="button" data-act="open">📂 エクスプローラーで開く</button><button type="button" data-act="copy">📋 パスをコピー</button>`;
  menu.style.left = `${Math.min(ev.clientX, window.innerWidth - 220)}px`;
  menu.style.top = `${Math.min(ev.clientY, window.innerHeight - 90)}px`;
  document.body.appendChild(menu);
  menu.addEventListener("click", async (e) => {
    const act = e.target.closest("button")?.dataset.act;
    closePathMenu();
    if (act === "open") await openPathInExplorer(path);
    else if (act === "copy") await copyTextToClipboard(path, "パス");
  });
});
document.addEventListener("click", (ev) => {
  if (!ev.target.closest(".path-menu")) closePathMenu();
});
document.addEventListener("keydown", (ev) => { if (ev.key === "Escape") closePathMenu(); });
