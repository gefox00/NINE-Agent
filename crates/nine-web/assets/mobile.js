let ws = null;
let wsReconnectTimer = null;
let wsBackoffMs = 1200;
let lastSeq = 0;
let curAssistant = null;
let curContent = null;
let curReason = null;
let curRawContent = "";
let mdRenderRaf = null;
let authRequired = false;
let currentDir = ".";
let initialReplayed = false;
let activeSessionId = null;
let activeTurnId = null;
let activeTurnState = "idle";
let currentApprovalMode = "auto-edit";
let sessionBusy = false;
let mCachedMessages = [];
let speechRec = null;
let toastTimer = null;
const clientId = `mobile-${Math.random().toString(36).slice(2, 8)}`;

// Cross-session global approval state
const pendingApprovals = new Map(); // request_id -> enriched approval object
const sessionTitles = new Map(); // session_id -> title
const dismissedModalIds = new Set(); // request_ids user explicitly minimized
const submittingApprovalIds = new Set(); // double-tap lock per request_id
const seenApprovalIds = new Set(); // avoid re-buzzing already alerted requests
let modalOpen = false;
let modalReqId = null;
let alwaysApprovedTools = [];
const approvalHistory = []; // local recent resolution log (max 30)

const apprPrefs = {
  autoPopup: true,
  vibrate: true,
  sound: false,
};

function loadApprPrefs() {
  try {
    const raw = localStorage.getItem("nine_mobile_appr_prefs");
    if (raw) {
      const parsed = JSON.parse(raw);
      if (typeof parsed.autoPopup === "boolean") apprPrefs.autoPopup = parsed.autoPopup;
      if (typeof parsed.vibrate === "boolean") apprPrefs.vibrate = parsed.vibrate;
      if (typeof parsed.sound === "boolean") apprPrefs.sound = parsed.sound;
    }
  } catch {}
  const pPop = document.getElementById("mPrefAutoPopup");
  const pVib = document.getElementById("mPrefVibrate");
  const pSnd = document.getElementById("mPrefSound");
  if (pPop) pPop.checked = apprPrefs.autoPopup;
  if (pVib) pVib.checked = apprPrefs.vibrate;
  if (pSnd) pSnd.checked = apprPrefs.sound;
}

function mSaveApprPrefs(playTestChime = false) {
  const pPop = document.getElementById("mPrefAutoPopup");
  const pVib = document.getElementById("mPrefVibrate");
  const pSnd = document.getElementById("mPrefSound");
  if (pPop) apprPrefs.autoPopup = pPop.checked;
  if (pVib) apprPrefs.vibrate = pVib.checked;
  if (pSnd) apprPrefs.sound = pSnd.checked;
  try {
    localStorage.setItem("nine_mobile_appr_prefs", JSON.stringify(apprPrefs));
  } catch {}
  if (playTestChime && apprPrefs.sound) {
    playApprovalChime();
  }
  showToast("通知設定を保存しました", "ok");
}

function playApprovalChime() {
  try {
    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    if (!AudioCtx) return;
    const ctx = new AudioCtx();
    const now = ctx.currentTime;
    const osc1 = ctx.createOscillator();
    const gain1 = ctx.createGain();
    osc1.type = "sine";
    osc1.frequency.setValueAtTime(784, now);
    osc1.frequency.setValueAtTime(1046.5, now + 0.11);
    gain1.gain.setValueAtTime(0.08, now);
    gain1.gain.exponentialRampToValueAtTime(0.001, now + 0.28);
    osc1.connect(gain1);
    gain1.connect(ctx.destination);
    osc1.start(now);
    osc1.stop(now + 0.29);
    setTimeout(() => { try { ctx.close(); } catch {} }, 400);
  } catch {}
}

function alertNewApproval() {
  if (apprPrefs.vibrate && typeof navigator.vibrate === "function") {
    try { navigator.vibrate([120, 60, 120]); } catch {}
  }
  if (apprPrefs.sound) {
    playApprovalChime();
  }
}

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

function showToast(msg, kind = "") {
  const el = document.getElementById("mToast");
  if (!el) return;
  el.textContent = msg;
  el.className = `m-toast show ${kind}`.trim();
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    el.classList.remove("show");
  }, 3200);
}

function isTurnActive(state) {
  return ["queued", "running", "waiting_for_approval", "executing_tool", "tool_execution", "compacting", "retrying", "cancelling"].includes(state);
}

function mUpdateTurnState(state, detail) {
  activeTurnState = state || "idle";
  const pill = document.getElementById("mTurnState");
  if (pill) {
    pill.textContent = activeTurnState === "waiting_for_approval"
      ? "承認待ち"
      : (activeTurnState === "incomplete_response" ? "未完了" : (detail ? `${activeTurnState}` : activeTurnState));
    if (activeTurnState === "waiting_for_approval" || activeTurnState === "awaiting_user") {
      pill.className = "m-pill warn";
    } else if (activeTurnState === "incomplete_response" || activeTurnState === "failed" || activeTurnState === "interrupted") {
      pill.className = "m-pill bad";
    } else if (isTurnActive(activeTurnState)) {
      pill.className = "m-pill ok";
    } else {
      pill.className = "m-pill";
    }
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

// ---------- Approval Metadata & Smart Formatting ----------

function riskMeta(risk) {
  switch (String(risk || "").toLowerCase()) {
    case "system_action":
      return { label: "🔴 システム操作", cls: "bad" };
    case "workspace_edit":
      return { label: "🟡 ファイル変更", cls: "warn" };
    case "read_only":
      return { label: "🟢 読み取り", cls: "ok" };
    default:
      return { label: `⚠ ${risk || "不明"}`, cls: "warn" };
  }
}

function sideEffectMeta(se) {
  switch (String(se || "").toLowerCase()) {
    case "process_exec": return "💻 コマンド実行";
    case "desktop_input": return "🖱 PC画面・入力操作";
    case "browser_state": return "🌐 ブラウザ操作";
    case "workspace_file": return "📝 ファイル書込";
    case "memory_write": return "🧠 記憶更新";
    case "engine_config": return "⚡ エンジン設定";
    case "external_mcp": return "🔌 外部MCP";
    case "none": return "👁 副作用なし";
    default: return se ? `⚙ ${se}` : "";
  }
}

function toolDescriptionJa(toolName) {
  const map = {
    run_command: "PC上でシェル / PowerShell コマンドを実行します",
    write_file: "ワークスペース内のファイルを新規作成または上書きします",
    edit_file: "ワークスペース内のファイルを部分編集します",
    apply_patch: "ワークスペース内のファイルへ差分パッチを適用します",
    delete_file: "ワークスペース内のファイルを削除します",
    pc_click: "Windows 画面上の指定座標をクリックします",
    pc_double_click: "Windows 画面上の指定座標をダブルクリックします",
    pc_move: "Windows のマウスカーソルを移動します",
    pc_type: "アクティブウィンドウへキーボード文字入力を送信します",
    pc_hotkey: "ショートカットキーを送信します",
    pc_scroll: "画面をスクロールします",
    pc_focus_window: "指定したウィンドウを前面へ切り替えます",
    browser_navigate: "ブラウザで指定 URL を開きます",
    browser_click: "ブラウザ上の要素をクリックします",
    browser_type: "ブラウザ上の入力欄へテキストを入力します",
    browser_eval: "ブラウザ上で JavaScript を実行します",
    nine_core_switch_profile: "NINE-Core 推論エンジンの動作プロファイルを切り替えます",
    blender_info: "ローカル Blender 環境と .blend シーン構成を調査します",
    blender_execute: "ヘッドレス Blender で Python (bpy) 3D シーン生成スクリプトを実行します",
    blender_validate_geometry: "Blender メッシュの多様体・法線・縮退面・スケールを検証します",
    blender_repair_geometry: "Blender メッシュの重複頂点・法線・穴・スケールを自動修復します",
    blender_render: "Blender シーンを PNG 静止画または MP4 動画へレンダリングします",
    blender_export: "Blender シーンを GLB / STL / PLY / OBJ / BLEND 形式で書き出します",
    blender_scene_reset: "Blender シーンを直前バックアップへ戻すか初期化します",
    web_search: "複数プロバイダ（SearXNG/Brave/Tavily/GitHub/arXiv/OpenAlex/Wikipedia等）で検索します",
    web_image_search: "Wikimedia Commons 等から参照画像を検索・保存します",
    search_status: "Web 検索プロバイダの稼働・遮断状態とレイテンシを確認します",
    rag_ingest_local: "ローカルファイル／フォルダを解析し SQLite RAG に蓄積します",
    rag_ingest_web: "Web ページを取得・構造化して SQLite RAG に蓄積します",
    rag_research: "指示されたトピックを複数クエリ・プロバイダ横断で調査し RAG に蓄積・検索します",
    rag_search: "蓄積された SQLite RAG ナレッジをハイブリッド検索します",
    rag_manage: "RAG コレクション・ドキュメント・調査メモの参照／追加／削除を行います",
  };
  return map[toolName] || "エージェントが外部ツールを実行しようとしています";
}

function parseArgsSafe(raw) {
  if (!raw) return null;
  if (typeof raw === "object") return raw;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

function renderSmartArgPreview(toolName, rawArgs) {
  const parsed = parseArgsSafe(rawArgs);
  if (!parsed || typeof parsed !== "object") {
    const txt = String(rawArgs || "").trim();
    if (!txt) return `<div class="m-appr-preview"><span class="m-muted">(引数なし)</span></div>`;
    return `<div class="m-appr-preview">${escHtml(txt.slice(0, 1200))}</div>`;
  }

  // Shell command execution
  if (parsed.command || parsed.cmd) {
    const cmd = parsed.command || parsed.cmd;
    const cwd = parsed.cwd || parsed.working_dir;
    return `<div class="m-appr-preview">
      <div class="m-appr-preview-label">実行コマンド${cwd ? ` (cwd: ${escHtml(cwd)})` : ""}</div>
      <div class="m-appr-preview-cmd">$ ${escHtml(cmd)}</div>
    </div>`;
  }

  // Blender Python (bpy) script preview
  if (parsed.code && String(toolName || "").startsWith("blender_")) {
    const sc = parsed.scene || "default";
    const body = String(parsed.code);
    return `<div class="m-appr-preview">
      <div class="m-appr-preview-label">🧊 Blender bpy スクリプト (scene: ${escHtml(sc)})</div>
      <div>${escHtml(body.slice(0, 1400))}${body.length > 1400 ? "\n…(省略)" : ""}</div>
    </div>`;
  }

  // Patch / Diff / File Write
  if (parsed.patch || parsed.diff) {
    const body = String(parsed.patch || parsed.diff);
    const path = parsed.path || parsed.file_path || "";
    return `<div class="m-appr-preview">
      ${path ? `<div class="m-appr-preview-label">対象ファイル: ${escHtml(path)}</div>` : ""}
      <div>${renderDiffHtml(body.slice(0, 2400))}</div>
    </div>`;
  }
  if ((parsed.path || parsed.file_path) && (parsed.content !== undefined || parsed.new_text !== undefined || parsed.replacement !== undefined)) {
    const path = parsed.path || parsed.file_path;
    const body = parsed.content ?? parsed.new_text ?? parsed.replacement ?? "";
    return `<div class="m-appr-preview">
      <div class="m-appr-preview-label">📄 ${escHtml(path)}</div>
      <div>${escHtml(String(body).slice(0, 1400))}${String(body).length > 1400 ? "\n…(省略)" : ""}</div>
    </div>`;
  }

  // PC Use / Browser / Generic key-value summary
  const rows = Object.entries(parsed).slice(0, 8).map(([k, v]) => {
    const val = typeof v === "string" ? v : JSON.stringify(v);
    const clipped = val.length > 260 ? `${val.slice(0, 260)}…` : val;
    return `<div><span class="m-muted">${escHtml(k)}:</span> ${escHtml(clipped)}</div>`;
  }).join("");
  return `<div class="m-appr-preview">${rows || '<span class="m-muted">(パラメータなし)</span>'}</div>`;
}

function normalizeApproval(raw) {
  const nowMs = Date.now();
  let remainingSecs = typeof raw.remaining_secs === "number" ? raw.remaining_secs : null;
  let ttlSecs = typeof raw.ttl_secs === "number" && raw.ttl_secs > 0 ? raw.ttl_secs : 300;
  if (remainingSecs === null && raw.expires_at) {
    const expMs = Date.parse(raw.expires_at);
    if (!Number.isNaN(expMs)) {
      remainingSecs = Math.max(0, Math.round((expMs - nowMs) / 1000));
    }
  }
  if (remainingSecs === null) remainingSecs = 300;
  ttlSecs = Math.max(ttlSecs, remainingSecs, 1);
  const localDeadlineMs = nowMs + remainingSecs * 1000;
  const sid = raw.session_id || "";
  return {
    request_id: raw.request_id,
    session_id: sid,
    session_title: raw.session_title || sessionTitles.get(sid) || sid || "不明なセッション",
    turn_id: raw.turn_id || "",
    call_id: raw.call_id || "",
    tool_name: raw.tool_name || "tool",
    arguments: raw.arguments || "",
    risk: raw.risk || "system_action",
    side_effect: raw.side_effect || "",
    reason: raw.reason || "",
    created_at: raw.created_at || null,
    expires_at: raw.expires_at || null,
    ttl_secs: ttlSecs,
    local_deadline_ms: localDeadlineMs,
  };
}

function remainingSecondsFor(item) {
  return Math.max(0, Math.ceil((item.local_deadline_ms - Date.now()) / 1000));
}

function formatCountdown(secs) {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

function orderedPendingApprovals() {
  return Array.from(pendingApprovals.values());
}

function decisionLabelJa(decision) {
  switch (decision) {
    case "approve_once": return "1回許可";
    case "approve_always_for_tool": return "常時許可";
    case "deny": return "拒否";
    default: return String(decision || "");
  }
}

function formatSourceLabel(reason) {
  if (!reason) return "";
  if (reason.includes(clientId)) return "このスマホ";
  if (reason.includes("mobile-")) return "別スマホ";
  if (reason.includes("desktop-")) return "PC側";
  if (reason.toLowerCase().includes("timed out")) return "期限切れ";
  if (reason.toLowerCase().includes("cancelled")) return "ターン中断";
  return reason;
}

function recordApprovalHistory(entry) {
  approvalHistory.unshift({
    time: new Date().toLocaleTimeString("ja-JP", { hour: "2-digit", minute: "2-digit", second: "2-digit" }),
    ...entry,
  });
  if (approvalHistory.length > 30) approvalHistory.length = 30;
  renderApprovalHistory();
}

function renderApprovalDetailsHtml(item, includeInlineActions = false) {
  const rm = riskMeta(item.risk);
  const seLabel = sideEffectMeta(item.side_effect);
  const isOther = Boolean(item.session_id && activeSessionId && item.session_id !== activeSessionId);
  const rem = remainingSecondsFor(item);
  const pct = Math.max(0, Math.min(100, (rem / Math.max(1, item.ttl_secs)) * 100));
  const ttlCls = rem <= 20 ? "urgent" : rem <= 60 ? "warn" : "";
  const parsedRaw = parseArgsSafe(item.arguments);
  const prettyRaw = parsedRaw ? JSON.stringify(parsedRaw, null, 2) : String(item.arguments || "(なし)");
  const safeReqId = escJsStr(item.request_id);
  const safeSid = escJsStr(item.session_id);
  const busy = submittingApprovalIds.has(item.request_id);

  let html = `
    <div class="m-appr-card ${isOther ? "other-session" : ""}" data-req-id="${escHtml(item.request_id)}">
      <div class="m-appr-badges">
        <span class="m-pill ${rm.cls}">${escHtml(rm.label)}</span>
        ${seLabel ? `<span class="m-pill accent">${escHtml(seLabel)}</span>` : ""}
        ${isOther ? `<span class="m-pill warn">🖥 PC / 別セッション</span>` : `<span class="m-pill">現在のセッション</span>`}
      </div>

      <div class="m-appr-session-row">
        <div style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">
          <span class="m-muted">セッション:</span>
          <b>${escHtml(item.session_title)}</b>
          <span class="m-mono m-muted">(${escHtml(item.session_id)})</span>
        </div>
        ${isOther ? `<button class="m-btn xs sec" type="button" onclick="mJumpToApprovalSession('${safeSid}')">会話を見る</button>` : ""}
      </div>

      <div class="m-appr-tool-box">
        <div class="m-appr-tool-name">⚙ ${escHtml(item.tool_name)}</div>
        <div class="m-appr-tool-desc">${escHtml(toolDescriptionJa(item.tool_name))}</div>
      </div>

      ${renderSmartArgPreview(item.tool_name, item.arguments)}

      <div class="m-appr-ttl-wrap">
        <div class="m-appr-ttl-row">
          <span>応答期限</span>
          <span class="m-appr-ttl-text" data-ttl-req="${escHtml(item.request_id)}">残り ${formatCountdown(rem)}</span>
        </div>
        <div class="m-appr-ttl-track">
          <div class="m-appr-ttl-fill ${ttlCls}" data-ttl-bar="${escHtml(item.request_id)}" style="width:${pct.toFixed(1)}%"></div>
        </div>
      </div>

      <details class="m-appr-raw">
        <summary>生パラメータ (JSON) をすべて表示</summary>
        <pre>${escHtml(prettyRaw)}</pre>
      </details>

      ${item.reason ? `<div class="m-appr-reason">${escHtml(item.reason)}</div>` : ""}
  `;

  if (includeInlineActions) {
    html += `
      <div class="m-appr-primary-row" style="margin-top:4px;">
        <button class="m-btn ok lg" type="button" ${busy ? "disabled" : ""} onclick="mApproveRequest('${safeReqId}', 'approve_once')">${busy ? "送信中..." : "✔ 1回だけ許可"}</button>
        <button class="m-btn bad lg" type="button" ${busy ? "disabled" : ""} onclick="mApproveRequest('${safeReqId}', 'deny')">${busy ? "送信中..." : "✖ 拒否する"}</button>
      </div>
      <div class="m-appr-secondary-row">
        <button class="m-btn sec-accent" type="button" ${busy ? "disabled" : ""} onclick="mApproveRequest('${safeReqId}', 'approve_always_for_tool')">★ このツールを常時許可</button>
        <button class="m-btn sec sm" type="button" onclick="mInspectPcBeforeApprove()">📷 PC画面</button>
      </div>
    `;
  }

  html += `</div>`;
  return html;
}

function renderPolicyUi() {
  const mode = currentApprovalMode || "auto-edit";
  const badge = document.getElementById("mPolicyBadge");
  if (badge) {
    badge.textContent = mode;
    badge.className = mode === "suggest" ? "m-pill ok" : mode === "full-auto" ? "m-pill warn" : "m-pill accent";
  }
  const sel = document.getElementById("mModeSel");
  if (sel) sel.value = mode;
  document.querySelectorAll("#mPolicyGrid .m-policy-btn").forEach((btn) => {
    btn.classList.toggle("active", btn.getAttribute("data-mode") === mode);
  });
  const hint = document.getElementById("mApprPolicyHint");
  if (hint) {
    if (mode === "suggest") {
      hint.textContent = "現在: suggest（都度確認）— ファイル編集・コマンド・PC/ブラウザ操作の前にここへ承認要求が届きます。";
    } else if (mode === "auto-edit") {
      hint.textContent = "現在: auto-edit（編集自動）— シェルコマンド実行・PC操作・ブラウザ操作の前にここへ承認要求が届きます。";
    } else {
      hint.textContent = "現在: full-auto（自律実行）— 自動実行モードのため承認要求は発生しません。確認したい場合は suggest または auto-edit に切り替えてください。";
    }
  }
}

function renderAlwaysTools() {
  const list = document.getElementById("mAlwaysToolsList");
  const revokeAll = document.getElementById("mRevokeAllBtn");
  if (!list) return;
  if (!Array.isArray(alwaysApprovedTools) || alwaysApprovedTools.length === 0) {
    if (revokeAll) revokeAll.style.display = "none";
    list.innerHTML = `<div class="m-muted">常時許可に登録されたツールはありません。</div>`;
    return;
  }
  if (revokeAll) revokeAll.style.display = "inline-block";
  list.innerHTML = alwaysApprovedTools.map((tool) => {
    const safeTool = escJsStr(tool);
    return `<div class="m-item">
      <div class="m-row" style="justify-content:space-between;">
        <b class="m-mono">★ ${escHtml(tool)}</b>
        <button class="m-btn xs bad" type="button" onclick="mRevokeAlways('${safeTool}')">解除</button>
      </div>
    </div>`;
  }).join("");
}

function renderApprovalHistory() {
  const el = document.getElementById("mApprHistoryList");
  if (!el) return;
  if (approvalHistory.length === 0) {
    el.innerHTML = `<div class="m-muted">まだ承認履歴はありません。</div>`;
    return;
  }
  el.innerHTML = approvalHistory.map((h) => {
    const icon = h.decision === "deny" ? "✖" : h.decision === "approve_always_for_tool" ? "★" : "✔";
    const cls = h.decision === "deny" ? "bad" : "ok";
    return `<div class="m-item">
      <div class="m-row" style="justify-content:space-between;">
        <b class="m-mono">${icon} ${escHtml(h.tool_name || h.request_id)}</b>
        <span class="m-pill ${cls}">${escHtml(decisionLabelJa(h.decision))}</span>
      </div>
      <div class="m-muted" style="margin-top:3px;">${escHtml(h.time)}${h.source ? ` • ${escHtml(h.source)}` : ""}${h.session_title ? ` • ${escHtml(h.session_title)}` : ""}</div>
    </div>`;
  }).join("");
}

function renderApprovalsUI() {
  const list = orderedPendingApprovals();
  const count = list.length;

  // Document title badge
  document.title = count > 0 ? `(${count}) 承認待ち — NINE-Agent` : "NINE-Agent Mobile";

  // Header approval button
  const hdrBtn = document.getElementById("mApprHdrBtn");
  const hdrTxt = document.getElementById("mApprHdrText");
  if (hdrBtn && hdrTxt) {
    if (count > 0) {
      hdrBtn.className = "m-appr-pill pending";
      hdrTxt.textContent = `承認 ${count}`;
    } else {
      hdrBtn.className = "m-appr-pill";
      hdrTxt.textContent = currentApprovalMode === "suggest" ? "確認" : "0";
    }
  }

  // Bottom tab badge
  const tabBadge = document.getElementById("mApprTabBadge");
  const tabBtn = document.getElementById("mTabApprovals");
  if (tabBadge) {
    tabBadge.style.display = count > 0 ? "inline-block" : "none";
    tabBadge.textContent = String(count);
  }
  if (tabBtn) {
    tabBtn.classList.toggle("has-pending", count > 0);
  }

  // Global sticky banner (visible on ALL tabs!)
  const bar = document.getElementById("mGlobalApprBar");
  if (bar) {
    if (count > 0) {
      const top = list[0];
      const rem = formatCountdown(remainingSecondsFor(top));
      const extra = count > 1 ? ` (+他${count - 1}件)` : "";
      const isOther = top.session_id && activeSessionId && top.session_id !== activeSessionId;
      document.getElementById("mGlobalApprTitle").textContent =
        `承認待ち: ${top.tool_name}${extra}`;
      document.getElementById("mGlobalApprMeta").textContent =
        `${isOther ? "[PC/別セッション] " : ""}${top.session_title} • 残り ${rem}`;
      bar.style.display = "flex";
    } else {
      bar.style.display = "none";
    }
  }

  // Queue count badge in Approval Center tab
  const qBadge = document.getElementById("mApprQueueBadge");
  if (qBadge) {
    qBadge.textContent = `${count}件`;
    qBadge.className = count > 0 ? "m-pill warn" : "m-pill ok";
  }

  // Queue list in Approval Center tab
  const qList = document.getElementById("mApprQueueList");
  if (qList) {
    if (count === 0) {
      qList.innerHTML = `<div class="m-empty-appr">
        <div class="m-empty-ico">✅</div>
        <div class="m-empty-title">現在、承認待ちの操作はありません</div>
        <div id="mApprPolicyHint" class="m-muted"></div>
      </div>`;
      renderPolicyUi();
    } else {
      qList.innerHTML = list.map((item) => renderApprovalDetailsHtml(item, true)).join("");
    }
  }

  // Bottom-sheet modal
  const modal = document.getElementById("mApprovalModal");
  if (!modal) return;
  if (count === 0) {
    modalOpen = false;
    modalReqId = null;
    modal.style.display = "none";
    return;
  }

  if (!modalReqId || !pendingApprovals.has(modalReqId)) {
    modalReqId = list[0].request_id;
  }

  if (modalOpen) {
    const idx = Math.max(0, list.findIndex((x) => x.request_id === modalReqId));
    const cur = list[idx] || list[0];
    modalReqId = cur.request_id;

    const qNav = document.getElementById("mSheetQueueNav");
    const qCnt = document.getElementById("mSheetQueueCount");
    if (qNav && qCnt) {
      qNav.style.display = count > 1 ? "inline-flex" : "none";
      qCnt.textContent = `${idx + 1}/${count}`;
    }

    const sub = document.getElementById("mSheetSubtitle");
    if (sub) {
      const isOther = cur.session_id && activeSessionId && cur.session_id !== activeSessionId;
      sub.textContent = isOther
        ? `PC / 別セッション (${cur.session_title}) からの承認要求`
        : `セッション「${cur.session_title}」からの承認要求`;
    }

    document.getElementById("mSheetBody").innerHTML = renderApprovalDetailsHtml(cur, false);
    const busy = submittingApprovalIds.has(cur.request_id);
    const bOk = document.getElementById("mModalBtnApprove");
    const bDeny = document.getElementById("mModalBtnDeny");
    const bAlw = document.getElementById("mModalBtnAlways");
    if (bOk) { bOk.disabled = busy; bOk.textContent = busy ? "送信中..." : "✔ 1回だけ許可"; }
    if (bDeny) { bDeny.disabled = busy; bDeny.textContent = busy ? "送信中..." : "✖ 拒否する"; }
    if (bAlw) { bAlw.disabled = busy; }

    modal.style.display = "flex";
  } else {
    modal.style.display = "none";
  }
}

function updateApprovalCountdownsTick() {
  if (pendingApprovals.size === 0) return;
  let expiredAny = false;
  for (const item of pendingApprovals.values()) {
    const rem = remainingSecondsFor(item);
    if (rem <= 0) expiredAny = true;
    const pct = Math.max(0, Math.min(100, (rem / Math.max(1, item.ttl_secs)) * 100));
    const cls = rem <= 20 ? "m-appr-ttl-fill urgent" : rem <= 60 ? "m-appr-ttl-fill warn" : "m-appr-ttl-fill";
    document.querySelectorAll(`[data-ttl-req="${CSS.escape(item.request_id)}"]`).forEach((el) => {
      el.textContent = `残り ${formatCountdown(rem)}`;
    });
    document.querySelectorAll(`[data-ttl-bar="${CSS.escape(item.request_id)}"]`).forEach((el) => {
      el.style.width = `${pct.toFixed(1)}%`;
      el.className = cls;
    });
  }
  const list = orderedPendingApprovals();
  if (list.length > 0) {
    const top = list[0];
    const isOther = top.session_id && activeSessionId && top.session_id !== activeSessionId;
    const metaEl = document.getElementById("mGlobalApprMeta");
    if (metaEl) {
      metaEl.textContent = `${isOther ? "[PC/別セッション] " : ""}${top.session_title} • 残り ${formatCountdown(remainingSecondsFor(top))}`;
    }
  }
  if (expiredAny && !authRequired) {
    mSyncApprovals(false).catch(() => {});
  }
}

function upsertPendingApproval(raw, fromLiveEvent = false) {
  if (!raw || !raw.request_id) return;
  const norm = normalizeApproval(raw);
  const isNew = !seenApprovalIds.has(norm.request_id);
  seenApprovalIds.add(norm.request_id);
  pendingApprovals.set(norm.request_id, norm);

  if (isNew) {
    alertNewApproval();
    if (apprPrefs.autoPopup && !dismissedModalIds.has(norm.request_id)) {
      modalReqId = norm.request_id;
      modalOpen = true;
    } else if (fromLiveEvent) {
      showToast(`⚠ 承認待ち: ${norm.tool_name}`, "warn");
    }
  }
  renderApprovalsUI();
}

function syncPendingApprovalSnapshot(list) {
  if (!Array.isArray(list)) return;
  const serverIds = new Set();
  let newlyArrived = null;

  for (const raw of list) {
    if (!raw || !raw.request_id) continue;
    serverIds.add(raw.request_id);
    const norm = normalizeApproval(raw);
    if (!seenApprovalIds.has(norm.request_id)) {
      seenApprovalIds.add(norm.request_id);
      newlyArrived = norm;
    }
    pendingApprovals.set(norm.request_id, norm);
  }

  for (const id of Array.from(pendingApprovals.keys())) {
    if (!serverIds.has(id)) {
      pendingApprovals.delete(id);
      dismissedModalIds.delete(id);
      submittingApprovalIds.delete(id);
    }
  }

  if (newlyArrived) {
    alertNewApproval();
    if (apprPrefs.autoPopup && !dismissedModalIds.has(newlyArrived.request_id)) {
      modalReqId = newlyArrived.request_id;
      modalOpen = true;
    }
  }
  renderApprovalsUI();
}

function mHeaderApprovalTap() {
  if (pendingApprovals.size > 0) {
    mOpenApprovalModal();
  } else {
    mTab("approvals", document.getElementById("mTabApprovals"));
  }
}

function mOpenApprovalModal(requestId = null) {
  if (pendingApprovals.size === 0) {
    mTab("approvals", document.getElementById("mTabApprovals"));
    return;
  }
  if (requestId && pendingApprovals.has(requestId)) {
    modalReqId = requestId;
  } else if (!modalReqId || !pendingApprovals.has(modalReqId)) {
    modalReqId = orderedPendingApprovals()[0].request_id;
  }
  dismissedModalIds.delete(modalReqId);
  modalOpen = true;
  renderApprovalsUI();
}

function mMinimizeApprovalModal() {
  if (modalReqId) dismissedModalIds.add(modalReqId);
  modalOpen = false;
  renderApprovalsUI();
}

function mStepModalApproval(delta) {
  const list = orderedPendingApprovals();
  if (list.length <= 1) return;
  const idx = Math.max(0, list.findIndex((x) => x.request_id === modalReqId));
  const next = (idx + delta + list.length) % list.length;
  modalReqId = list[next].request_id;
  renderApprovalsUI();
}

function mInspectPcBeforeApprove() {
  mMinimizeApprovalModal();
  mTab("pc", document.getElementById("mTabPc"));
  mCapturePc().catch(() => {});
}

async function mJumpToApprovalSession(sid) {
  mMinimizeApprovalModal();
  if (sid && sid !== activeSessionId) {
    await mResumeSession(sid);
  } else {
    mTab("chat", document.getElementById("mTabChat"));
  }
}

function mApproveActive(decision) {
  if (!modalReqId) return;
  mApproveRequest(modalReqId, decision);
}

async function mApproveRequest(requestId, decision) {
  if (!requestId || submittingApprovalIds.has(requestId)) return;
  const item = pendingApprovals.get(requestId);
  submittingApprovalIds.add(requestId);
  renderApprovalsUI();

  try {
    const resp = await mFetch(`/api/approvals/${encodeURIComponent(requestId)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ decision, client_id: clientId }),
    });
    const data = await resp.json().catch(() => ({}));

    if (resp.ok && data.ok) {
      pendingApprovals.delete(requestId);
      dismissedModalIds.delete(requestId);
      const toolLabel = (item && item.tool_name) || data.tool_name || "ツール";
      recordApprovalHistory({
        request_id: requestId,
        tool_name: toolLabel,
        session_title: item ? item.session_title : "",
        decision,
        source: "このスマホ",
      });
      showToast(
        decision === "deny"
          ? `✖ ${toolLabel} を拒否しました`
          : `✔ ${toolLabel} を${decisionLabelJa(decision)}しました`,
        decision === "deny" ? "bad" : "ok"
      );
      if (decision === "approve_always_for_tool") {
        mSyncApprovals(false).catch(() => {});
      }
      // Advance modal to next queued approval automatically, or close if empty
      const remaining = orderedPendingApprovals();
      if (remaining.length > 0) {
        modalReqId = remaining[0].request_id;
      } else {
        modalOpen = false;
        modalReqId = null;
      }
    } else if (resp.status === 409) {
      pendingApprovals.delete(requestId);
      dismissedModalIds.delete(requestId);
      showToast("すでに別端末で処理済み、または期限切れです", "warn");
      await mSyncApprovals(false);
    } else {
      throw new Error(data.error || `HTTP ${resp.status}`);
    }
  } catch (err) {
    // Fallback to WS if HTTP failed transiently while WS happens to be open
    if (err.message !== "unauthorized" && ws && ws.readyState === 1) {
      ws.send(JSON.stringify({
        action: "approve",
        request_id: requestId,
        decision,
        client_id: clientId,
      }));
      pendingApprovals.delete(requestId);
      showToast("WebSocket 経由で承認を送信しました", "ok");
    } else if (err.message !== "unauthorized") {
      showToast(`送信失敗: ${err.message}（再試行してください）`, "bad");
    }
  } finally {
    submittingApprovalIds.delete(requestId);
    renderApprovalsUI();
  }
}

async function mSyncApprovals(showFeedback = false) {
  if (authRequired) return;
  try {
    const r = await mFetch("/api/approvals").then((x) => x.json());
    if (r.approval_mode) {
      currentApprovalMode = r.approval_mode;
      renderPolicyUi();
    }
    if (Array.isArray(r.always_approved_tools)) {
      alwaysApprovedTools = r.always_approved_tools;
      renderAlwaysTools();
    }
    syncPendingApprovalSnapshot(r.approvals || []);
    if (showFeedback) {
      showToast(
        (r.approvals || []).length > 0
          ? `承認待ち ${r.approvals.length} 件を同期しました`
          : "承認待ちはありません",
        "ok"
      );
    }
  } catch {}
}

async function mRevokeAlways(toolName) {
  try {
    const r = await mFetch(`/api/approvals/always/${encodeURIComponent(toolName)}`, {
      method: "DELETE",
    }).then((x) => x.json());
    if (Array.isArray(r.always_approved_tools)) {
      alwaysApprovedTools = r.always_approved_tools;
      renderAlwaysTools();
    }
    showToast(toolName === "*" ? "常時許可をすべて解除しました" : `${toolName} の常時許可を解除しました`, "ok");
  } catch (e) {
    showToast(`解除失敗: ${e.message}`, "bad");
  }
}

// ---------- Networking & Auth ----------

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
    // Always resync pending approvals immediately on reconnect (catches PC approvals during phone sleep)
    mSyncApprovals(false).catch(() => {});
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

// ---------- Chat Rendering ----------

function renderDiffHtml(diff) {
  return String(diff || "").split("\n").map((l) => {
    const e = escHtml(l);
    if (l.startsWith("+") && !l.startsWith("+++")) return `<div class="diff-add">${e}</div>`;
    if (l.startsWith("-") && !l.startsWith("---")) return `<div class="diff-del">${e}</div>`;
    if (l.startsWith("@@")) return `<div class="diff-hunk">${e}</div>`;
    return `<div>${e}</div>`;
  }).join("");
}

function scrollChat(force = false) {
  const log = document.getElementById("mChatLog");
  if (!log) return;
  if (force || log.scrollHeight - log.scrollTop - log.clientHeight < 140) {
    log.scrollTop = log.scrollHeight;
  }
}

function renderMarkdownInto(el, rawText) {
  if (!el) return;
  if (window.NineMarkdown && typeof window.NineMarkdown.render === "function") {
    el.innerHTML = window.NineMarkdown.render(rawText || "");
  } else {
    el.textContent = rawText || "";
  }
}

function flushAssistantRender() {
  if (mdRenderRaf !== null) {
    cancelAnimationFrame(mdRenderRaf);
    mdRenderRaf = null;
  }
  if (curContent) {
    renderMarkdownInto(curContent, curRawContent);
    scrollChat();
  }
}

function scheduleAssistantRender() {
  if (mdRenderRaf !== null) return;
  mdRenderRaf = requestAnimationFrame(() => {
    mdRenderRaf = null;
    if (curContent) {
      renderMarkdownInto(curContent, curRawContent);
      scrollChat();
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
  curAssistant = null;
  curContent = null;
  curReason = null;
  curRawContent = "";
}

function appendMsg(cls, text) {
  const log = document.getElementById("mChatLog");
  const d = document.createElement("div");
  d.className = `m-msg ${cls}`;
  d.textContent = text;
  log.appendChild(d);
  scrollChat(true);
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
  curContent.className = "md-body";
  curRawContent = "";
  curAssistant.appendChild(det);
  curAssistant.appendChild(curContent);
  log.appendChild(curAssistant);
}

function mSummarizeToolArgs(rawArgs) {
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

function mFormatToolArgsPretty(rawArgs) {
  const s = String(rawArgs || "").trim();
  if (!s) return "";
  try {
    return JSON.stringify(JSON.parse(s), null, 2);
  } catch {
    return s;
  }
}

function populateMobileToolCard(card, opts) {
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
  card.className = `m-tool${statusClass ? ` ${statusClass}` : ""}`;
  if (args) card.dataset.args = args;
  card.open = Boolean(open);
  const preview = mSummarizeToolArgs(args || card.dataset.args || "").slice(0, 60);
  const prettyArgs = mFormatToolArgsPretty(args || card.dataset.args || "");

  let bodyHtml = "";
  if (prettyArgs) {
    bodyHtml += `<div class="m-tool-label">パラメータ</div><pre class="m-tool-out">${escHtml(prettyArgs.slice(0, 2000))}</pre>`;
  }
  if (outputText) {
    bodyHtml += `<div class="m-tool-label">出力</div><pre class="m-tool-out">${escHtml(outputText.slice(0, 3000))}</pre>`;
  }
  if (diff) {
    bodyHtml += `<div class="m-tool-label">差分</div><div class="m-diff">${renderDiffHtml(diff)}</div>`;
  }
  if (artifactPath) {
    const fname = artifactPath.split(/[\\/]/).pop();
    const ext = (fname.split(".").pop() || "").toLowerCase();
    const baseUrl = mMediaUrlForPath(artifactPath);
    const url = `${baseUrl}${baseUrl.includes("?") ? "&" : "?"}t=${Date.now()}`;
    const dlUrl = `${baseUrl}${baseUrl.includes("?") ? "&" : "?"}download=1`;
    if (["png", "jpg", "jpeg", "webp", "gif"].includes(ext)) {
      bodyHtml += `<div class="m-tool-label">キャプチャ / レンダリング</div><img class="m-shot-img" src="${escHtml(url)}" alt="${escHtml(fname)}" onclick="openImgModal(this.src)" />`;
    } else if (ext === "mp4") {
      bodyHtml += `<div class="m-tool-label">動画出力</div><video class="m-shot-img" controls playsinline preload="metadata" src="${escHtml(url)}"></video><div style="margin-top:4px;"><a class="m-btn xs sec" href="${escHtml(dlUrl)}" style="text-decoration:none;display:inline-block;">⬇ ${escHtml(fname)}</a></div>`;
    } else {
      bodyHtml += `<div class="m-tool-label">3D モデル / 出力ファイル</div><div class="m-row" style="justify-content:space-between;"><span class="m-mono">🧊 ${escHtml(fname)}</span><a class="m-btn xs primary" href="${escHtml(dlUrl)}" style="text-decoration:none;">⬇ ダウンロード</a></div>`;
    }
  }
  if (!bodyHtml) {
    bodyHtml = `<div class="m-muted">ログ出力なし</div>`;
  }

  card.innerHTML = `<summary class="m-tool-head">
      <span class="m-tool-head-left">
        <span class="m-tool-chevron">▸</span>
        <span class="m-tool-name">${escHtml(badge)} ${escHtml(name)}</span>
        ${preview ? `<span class="m-tool-preview">${escHtml(preview)}</span>` : ""}
      </span>
      <span class="m-tool-meta">${escHtml(meta)}</span>
    </summary>
    <div class="m-tool-body">${bodyHtml}</div>`;
}

function mToggleAllTools() {
  const cards = Array.from(document.querySelectorAll("#mChatLog details.m-tool"));
  if (cards.length === 0) {
    showToast("ツールログはまだありません");
    return;
  }
  const anyClosed = cards.some((c) => !c.open);
  cards.forEach((c) => { c.open = anyClosed; });
  const chip = document.getElementById("mToggleToolsChip");
  if (chip) chip.textContent = anyClosed ? "📁 ツール折畳" : "📂 ツール展開";
}

async function mCopyText(text, label) {
  const val = String(text ?? "");
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(val);
    } else {
      throw new Error("no clipboard api");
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
  showToast(`📋 ${label || "テキスト"}をコピーしました`, "ok");
}

function mFormatMessagesMd(messages, summaryObj) {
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

function mFindPrevUserIdx(messages, idx) {
  for (let i = idx - 1; i >= 0; i--) {
    if (messages[i] && messages[i].role === "user") return i;
  }
  return -1;
}

function mMakeMsgActionBar(index, role, messages) {
  const bar = document.createElement("div");
  bar.className = "m-msg-actions";
  const msg = messages[index] || {};

  const cp = document.createElement("button");
  cp.type = "button";
  cp.className = "m-msg-act";
  cp.textContent = "📋 コピー";
  cp.onclick = () => mCopyText(msg.content || "", `メッセージ[${index}]`);
  bar.appendChild(cp);

  const ed = document.createElement("button");
  ed.type = "button";
  ed.className = "m-msg-act";
  ed.textContent = "✎ 編集";
  ed.onclick = () => mOpenInlineEdit(bar.parentElement, index, role);
  bar.appendChild(ed);

  if (role === "user") {
    const rs = document.createElement("button");
    rs.type = "button";
    rs.className = "m-msg-act resend";
    rs.textContent = "↻ 再送信";
    rs.onclick = () => mResendFromMessage(index, null);
    bar.appendChild(rs);
  } else if (role === "assistant") {
    const prevU = mFindPrevUserIdx(messages, index);
    if (prevU >= 0) {
      const rg = document.createElement("button");
      rg.type = "button";
      rg.className = "m-msg-act resend";
      rg.textContent = "↻ 再生成";
      rg.onclick = () => mResendFromMessage(prevU, null);
      bar.appendChild(rg);
    }
  }
  return bar;
}

function mOpenInlineEdit(bubble, index, role) {
  if (!bubble || bubble.querySelector(".m-msg-edit-box")) return;
  if (isTurnActive(activeTurnState)) {
    showToast("実行中は編集できません", "warn");
    return;
  }
  const orig = mCachedMessages[index] || {};
  const box = document.createElement("div");
  box.className = "m-msg-edit-box";
  const ta = document.createElement("textarea");
  ta.rows = 4;
  ta.value = orig.content || "";
  const row = document.createElement("div");
  row.className = "m-row";
  row.style.gap = "6px";
  row.style.justifyContent = "flex-end";

  const save = document.createElement("button");
  save.type = "button";
  save.className = "m-btn xs ok";
  save.textContent = "💾 保存";
  save.onclick = async () => {
    const ok = await mSaveMessageEdit(index, ta.value);
    if (ok) await mReloadSnapshot(activeSessionId, true);
  };
  row.appendChild(save);

  if (role === "user") {
    const sr = document.createElement("button");
    sr.type = "button";
    sr.className = "m-btn xs primary";
    sr.textContent = "↻ 保存＆再送信";
    sr.onclick = () => mResendFromMessage(index, ta.value);
    row.appendChild(sr);
  }
  const cn = document.createElement("button");
  cn.type = "button";
  cn.className = "m-btn xs sec";
  cn.textContent = "閉じる";
  cn.onclick = () => box.remove();
  row.appendChild(cn);

  box.appendChild(ta);
  box.appendChild(row);
  bubble.appendChild(box);
  ta.focus();
}

async function mSaveMessageEdit(index, content) {
  if (!activeSessionId) return false;
  try {
    const r = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/messages/${index}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ content }),
    });
    const d = await r.json();
    if (!r.ok || !d.ok) {
      showToast(`編集失敗: ${d.error || r.status}`, "bad");
      return false;
    }
    mCachedMessages = d.messages || [];
    showToast("保存しました", "ok");
    return true;
  } catch (e) {
    showToast(`編集エラー: ${e.message || e}`, "bad");
    return false;
  }
}

async function mResendFromMessage(index, overrideContent) {
  if (!activeSessionId) return;
  if (isTurnActive(activeTurnState)) {
    showToast("実行中は再送信できません", "warn");
    return;
  }
  const hasLater = mCachedMessages.slice(index + 1).some((m) => m.role === "user");
  if (hasLater && !confirm(`メッセージ[${index}]から再送信します。以降の履歴は置換されます。よろしいですか？`)) {
    return;
  }
  const body = { index, client_id: clientId };
  if (overrideContent !== null && overrideContent !== undefined) body.content = overrideContent;
  try {
    const r = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/resend`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const d = await r.json();
    if (!r.ok || !d.ok) {
      showToast(`再送信失敗: ${d.error || r.status}`, "bad");
      return;
    }
    mCloseContextModal();
    mUpdateTurnState("queued", "resending");
    await mReloadSnapshot(activeSessionId, true);
    showToast("再送信を開始しました", "ok");
  } catch (e) {
    showToast(`再送信エラー: ${e.message || e}`, "bad");
  }
}

async function mCopyFullContext(fmt) {
  if (!activeSessionId) return;
  try {
    const d = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context`).then((r) => r.json());
    if (!d.ok) {
      showToast(`取得失敗: ${d.error || "unknown"}`, "bad");
      return;
    }
    const txt = fmt === "json"
      ? JSON.stringify({ session_id: d.session_id, title: d.title, summary: d.summary, messages: d.messages }, null, 2)
      : mFormatMessagesMd(d.messages, d.summary);
    await mCopyText(txt, fmt === "json" ? "コンテキストJSON" : "コンテキストMD");
  } catch (e) {
    showToast(`コピー失敗: ${e.message || e}`, "bad");
  }
}

function mSwitchCtxTab(name) {
  ["messages", "summary", "raw"].forEach((t) => {
    const cap = t[0].toUpperCase() + t.slice(1);
    document.getElementById(`mCtxBtn${cap}`)?.classList.toggle("active", t === name);
    document.getElementById(`mCtxTab${cap}`)?.classList.toggle("active", t === name);
  });
}

async function mOpenContextModal() {
  const m = document.getElementById("mContextModal");
  if (!m) return;
  m.style.display = "flex";
  await mLoadContextModal();
}

function mCloseContextModal() {
  const m = document.getElementById("mContextModal");
  if (m) m.style.display = "none";
}

async function mLoadContextModal() {
  if (!activeSessionId) return;
  const st = document.getElementById("mCtxStatus");
  if (st) st.textContent = "読み込み中...";
  try {
    const d = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context`).then((r) => r.json());
    if (!d.ok) {
      if (st) st.textContent = `取得失敗: ${d.error || "unknown"}`;
      return;
    }
    mCachedMessages = d.messages || [];
    const b = d.budget || {};
    const pct = Math.round((b.usage_ratio || 0) * 100);
    const sub = document.getElementById("mCtxBudgetSub");
    if (sub) sub.textContent = `~${b.total_used_tokens || 0} / ${b.model_context_limit || 0} tok (${pct}%) • v${d.summary_version || 0}`;
    if (st) st.textContent = `${d.session_id} (${mCachedMessages.length} 件)`;
    const list = document.getElementById("mCtxMsgList");
    if (list) {
      list.innerHTML = "";
      mCachedMessages.forEach((m, i) => {
        const card = document.createElement("div");
        card.className = "m-ctx-card";
        const hdr = document.createElement("div");
        hdr.className = "m-row";
        hdr.style.justifyContent = "space-between";
        hdr.innerHTML = `<span class="m-mono"><b>${escHtml(m.role)}</b> #${i}${m.name ? ` • ${escHtml(m.name)}` : ""}</span>`;
        const ta = document.createElement("textarea");
        ta.className = "m-ctx-ta";
        ta.rows = Math.min(6, Math.max(2, String(m.content || "").split("\n").length));
        ta.value = m.content || "";
        const btns = document.createElement("div");
        btns.className = "m-row";
        btns.style.gap = "5px";
        const cp = document.createElement("button");
        cp.type = "button"; cp.className = "m-btn xs sec"; cp.textContent = "📋";
        cp.onclick = () => mCopyText(ta.value, `メッセージ[${i}]`);
        btns.appendChild(cp);
        const sv = document.createElement("button");
        sv.type = "button"; sv.className = "m-btn xs ok"; sv.textContent = "💾";
        sv.onclick = async () => {
          if (await mSaveMessageEdit(i, ta.value)) {
            await mReloadSnapshot(activeSessionId, true);
            await mLoadContextModal();
          }
        };
        btns.appendChild(sv);
        if (m.role === "user") {
          const rs = document.createElement("button");
          rs.type = "button"; rs.className = "m-btn xs primary"; rs.textContent = "↻";
          rs.onclick = () => mResendFromMessage(i, ta.value);
          btns.appendChild(rs);
        }
        hdr.appendChild(btns);
        card.appendChild(hdr);
        card.appendChild(ta);
        list.appendChild(card);
      });
    }
    const sa = document.getElementById("mCtxSummaryArea");
    if (sa) sa.value = d.summary ? JSON.stringify(d.summary, null, 2) : "";
    const ra = document.getElementById("mCtxRawArea");
    if (ra) ra.value = JSON.stringify(mCachedMessages, null, 2);
  } catch (e) {
    if (st) st.textContent = `エラー: ${e.message || e}`;
  }
}

async function mCopyCtxSummary() {
  await mCopyText(document.getElementById("mCtxSummaryArea")?.value || "", "要約JSON");
}

async function mSaveCtxSummary() {
  if (!activeSessionId) return;
  const raw = (document.getElementById("mCtxSummaryArea")?.value || "").trim();
  let summary = null;
  if (raw) {
    try { summary = JSON.parse(raw); } catch (e) {
      document.getElementById("mCtxStatus").textContent = `JSONエラー: ${e.message}`;
      return;
    }
  }
  const r = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/summary`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ summary }),
  });
  const d = await r.json();
  if (!r.ok || !d.ok) {
    showToast(`保存失敗: ${d.error || r.status}`, "bad");
    return;
  }
  showToast(`要約を保存しました (v${d.summary_version})`, "ok");
  await mLoadContextModal();
}

async function mClearCtxSummary() {
  if (!confirm("構造化要約 (summary_json) をクリアしますか？")) return;
  document.getElementById("mCtxSummaryArea").value = "";
  await mSaveCtxSummary();
}

async function mSaveCtxRawJson() {
  if (!activeSessionId) return;
  const raw = (document.getElementById("mCtxRawArea")?.value || "").trim();
  let messages;
  try {
    messages = JSON.parse(raw);
    if (!Array.isArray(messages)) throw new Error("配列である必要があります");
  } catch (e) {
    document.getElementById("mCtxStatus").textContent = `JSONエラー: ${e.message}`;
    return;
  }
  const r = await mFetch(`/api/sessions/${encodeURIComponent(activeSessionId)}/context/messages`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ messages }),
  });
  const d = await r.json();
  if (!r.ok || !d.ok) {
    showToast(`保存失敗: ${d.error || r.status}`, "bad");
    return;
  }
  mCachedMessages = d.messages || [];
  await mReloadSnapshot(activeSessionId, true);
  await mLoadContextModal();
  showToast("JSONを保存しました", "ok");
}

function mMediaUrlForPath(raw) {
  if (window.NineMarkdown && typeof window.NineMarkdown.mediaUrlForPath === "function") {
    const u = window.NineMarkdown.mediaUrlForPath(raw);
    if (u) return u;
  }
  const s = String(raw || "").trim();
  if (!s) return "";
  if (s.startsWith("/") || s.startsWith("data:image/") || /^https?:\/\//i.test(s)) return s;
  return `/api/workspace-media?path=${encodeURIComponent(s)}`;
}

function mBuildMediaGallery(refs, standalone) {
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
    img.onclick = () => openImgModal(img.src);
    img.onerror = () => {
      card.remove();
      if (!wrap.children.length) wrap.remove();
    };
    card.appendChild(img);
    if (!url.startsWith("data:")) {
      const cap = document.createElement("div");
      cap.className = "chat-media-cap";
      const dl = `${url}${url.includes("?") ? "&" : "?"}download=1`;
      cap.innerHTML = `<span title="${escHtml(label)}">${escHtml(label)}</span><a href="${escHtml(dl)}">⬇</a>`;
      card.appendChild(cap);
    }
    wrap.appendChild(card);
  });
  return wrap.children.length ? wrap : null;
}

function mExtractImageRefs(text, extraPaths, existingContainer) {
  const seen = new Set();
  if (existingContainer) {
    existingContainer.querySelectorAll("img").forEach((img) => {
      const s = img.getAttribute("src");
      if (s) seen.add(s);
    });
  }
  const refs = [];
  const addRef = (url, label, raw) => {
    if (!url || seen.has(url)) return;
    seen.add(url);
    refs.push({ url, label: label || "image", raw: raw || "" });
  };
  (extraPaths || []).forEach((p) => {
    if (!p) return;
    const url = mMediaUrlForPath(p);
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

window.NineMedia = { open: (src) => openImgModal(src) };

function renderMobileHistory(messages) {
  const log = document.getElementById("mChatLog");
  log.innerHTML = "";
  resetAssistantStream(false);
  mCachedMessages = Array.isArray(messages) ? messages : [];
  if (mCachedMessages.length === 0) {
    const sys = document.createElement("div");
    sys.className = "m-sys";
    sys.textContent = "NINE-Agent モバイル UI 準備完了。PC 側で発生した承認要求もリアルタイムで届きます。";
    log.appendChild(sys);
    return;
  }
  const toolCardsById = new Map();
  mCachedMessages.forEach((m, idx) => {
    if (m.role === "user" && (m.content || (Array.isArray(m.image_urls) && m.image_urls.length > 0))) {
      const div = appendMsg("user", m.content || "");
      div.dataset.msgIndex = String(idx);
      const uRefs = mExtractImageRefs("", m.image_urls || [], div);
      const uGal = mBuildMediaGallery(uRefs, false);
      if (uGal) div.appendChild(uGal);
      div.appendChild(mMakeMsgActionBar(idx, "user", mCachedMessages));
    } else if (m.role === "assistant") {
      if (m.reasoning_content || m.content) {
        const div = document.createElement("div");
        div.className = "m-msg assistant";
        div.dataset.msgIndex = String(idx);
        if (m.reasoning_content) {
          const det = document.createElement("details");
          det.innerHTML = `<summary class="m-muted" style="cursor:pointer;">💭 思考プロセス</summary><div class="rtxt m-muted" style="margin-top:4px;">${escHtml(m.reasoning_content)}</div>`;
          div.appendChild(det);
        }
        if (m.content) {
          const body = document.createElement("div");
          body.className = "md-body";
          renderMarkdownInto(body, m.content);
          div.appendChild(body);
          const aRefs = mExtractImageRefs(m.content, [], body);
          const aGal = mBuildMediaGallery(aRefs, false);
          if (aGal) div.appendChild(aGal);
        }
        div.appendChild(mMakeMsgActionBar(idx, "assistant", mCachedMessages));
        log.appendChild(div);
      }
      if (Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
        for (const tc of m.tool_calls) {
          const card = document.createElement("details");
          const fn = (tc.function && tc.function.name) || "tool";
          const args = (tc.function && tc.function.arguments) || "";
          populateMobileToolCard(card, {
            badge: "⚙",
            name: fn,
            meta: "履歴",
            args,
            open: false,
          });
          if (tc.id) toolCardsById.set(tc.id, { card, name: fn, args });
          log.appendChild(card);
        }
      }
    } else if (m.role === "tool" && m.content) {
      const paired = m.tool_call_id ? toolCardsById.get(m.tool_call_id) : null;
      const tRefs = mExtractImageRefs(m.content, [], null);
      const firstImg = tRefs.length > 0 ? tRefs[0].raw || tRefs[0].label : "";
      let targetCard;
      if (paired) {
        populateMobileToolCard(paired.card, {
          badge: "📦",
          name: m.name || paired.name,
          meta: "結果",
          args: paired.args,
          outputText: m.content,
          artifactPath: firstImg,
          statusClass: "is-ok",
          open: false,
        });
        targetCard = paired.card;
      } else {
        const card = document.createElement("details");
        populateMobileToolCard(card, {
          badge: "📦",
          name: m.name || "tool",
          meta: "結果",
          outputText: m.content,
          artifactPath: firstImg,
          statusClass: "is-ok",
          open: false,
        });
        log.appendChild(card);
        targetCard = card;
      }
      const tGal = mBuildMediaGallery(tRefs, true);
      if (tGal && targetCard && targetCard.parentElement) {
        targetCard.insertAdjacentElement("afterend", tGal);
      }
    } else if (m.role === "system" && m.content) {
      appendMsg("info", m.content);
    }
  });
  scrollChat(true);
}

function openImgModal(src) {
  document.getElementById("imgModalSrc").src = src;
  document.getElementById("imgModal").style.display = "flex";
}
function closeImgModal() {
  document.getElementById("imgModal").style.display = "none";
}

// ---------- WebSocket Event Handling ----------

function handleEvent(ev) {
  if (!ev || typeof ev !== "object") return;

  // Monotonic sequence deduplication
  if (typeof ev.seq === "number" && ev.seq > 0) {
    if (ev.type !== "resync_required" && ev.seq <= lastSeq) {
      return;
    }
    if (ev.seq > lastSeq) lastSeq = ev.seq;
  }

  // Global events (ALWAYS processed regardless of activeSessionId!)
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
    mSyncApprovals(false).catch(() => {});
    return;
  }
  if (ev.type === "session_updated") {
    mLoadSessions().catch(() => {});
    if (
      ev.session_id === activeSessionId &&
      ["context_edited", "context_replaced", "summary_edited", "context_resent"].includes(ev.action) &&
      !isTurnActive(activeTurnState)
    ) {
      mReloadSnapshot(activeSessionId, true).catch(() => {});
    }
    return;
  }
  if (ev.type === "persistence_failed") {
    const sidTag = ev.session_id ? ` [${ev.session_id}]` : "";
    const msg = `⚠ 保存失敗${sidTag} (${ev.operation}): ${ev.message}`;
    mShowPersistBanner(msg);
    if (!ev.session_id || !activeSessionId || ev.session_id === activeSessionId) {
      appendMsg("err", msg);
    }
    return;
  }

  // CRITICAL: Handle approvals GLOBALLY across ALL sessions so PC-initiated approvals ALWAYS reach the phone!
  if (ev.type === "approval_required") {
    upsertPendingApproval(ev, true);
    if (ev.session_id && activeSessionId && ev.session_id === activeSessionId) {
      mUpdateTurnState("waiting_for_approval");
    }
    mLoadSessions().catch(() => {});
    return;
  }
  if (ev.type === "approval_resolved") {
    const prev = pendingApprovals.get(ev.request_id);
    pendingApprovals.delete(ev.request_id);
    dismissedModalIds.delete(ev.request_id);
    submittingApprovalIds.delete(ev.request_id);
    const srcLabel = formatSourceLabel(ev.reason);
    const resolvedByMe = Boolean(ev.reason && ev.reason.includes(clientId));
    if (prev && !resolvedByMe) {
      recordApprovalHistory({
        request_id: ev.request_id,
        tool_name: prev.tool_name,
        session_title: prev.session_title,
        decision: ev.decision,
        source: srcLabel || "他端末",
      });
      showToast(
        `${srcLabel ? `${srcLabel}で` : ""}${decisionLabelJa(ev.decision)}: ${prev.tool_name}`,
        ev.decision === "deny" ? "warn" : "ok"
      );
    }
    renderApprovalsUI();
    if (ev.decision === "approve_always_for_tool") {
      mSyncApprovals(false).catch(() => {});
    }
    mLoadSessions().catch(() => {});
    return;
  }

  // Strict chat-stream session isolation: don't mix another session's chat stream into viewed chat
  if (ev.session_id && activeSessionId && ev.session_id !== activeSessionId) {
    if (["turn_started", "turn_completed", "turn_incomplete", "turn_cancelled", "turn_state_changed"].includes(ev.type)) {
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
      resetAssistantStream(true);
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
      curRawContent += ev.delta;
      scheduleAssistantRender();
      break;
    case "tool_call_started": {
      resetAssistantStream(true);
      const log = document.getElementById("mChatLog");
      const card = document.createElement("details");
      card.id = `mtc-${ev.call_id}`;
      populateMobileToolCard(card, {
        badge: "⏳",
        name: ev.name,
        meta: "実行中...",
        args: ev.arguments || "",
        open: false,
      });
      log.appendChild(card);
      scrollChat(true);
      break;
    }
    case "tool_call_completed": {
      const log = document.getElementById("mChatLog");
      const existing = document.getElementById(`mtc-${ev.call_id}`);
      const card = existing && existing.tagName === "DETAILS" ? existing : document.createElement("details");
      const ok = Boolean(ev.output && ev.output.ok);
      const hasArtifact = Boolean(ev.output && ev.output.artifact_path);
      populateMobileToolCard(card, {
        badge: ok ? "✅" : "❌",
        name: ev.name,
        meta: `${ev.duration_ms}ms`,
        args: card.dataset.args || "",
        outputText: (ev.output && ev.output.content) || "",
        diff: (ev.output && ev.output.diff) || "",
        artifactPath: (ev.output && ev.output.artifact_path) || "",
        statusClass: ok ? "is-ok" : "is-err",
        open: !ok || hasArtifact,
      });
      if (!card.parentElement) log.appendChild(card);
      const liveArt = (ev.output && ev.output.artifact_path) || "";
      const liveRefs = mExtractImageRefs((ev.output && ev.output.content) || "", liveArt ? [liveArt] : [], null);
      const liveGal = mBuildMediaGallery(liveRefs, true);
      if (liveGal) card.insertAdjacentElement("afterend", liveGal);
      scrollChat();
      break;
    }
    case "turn_completed": {
      resetAssistantStream(true);
      activeTurnId = null;
      mUpdateTurnState("completed");
      const t = ev.timings || {};
      const tpsLbl = t.timings_present === false ? "t/s N/A" : `${(t.predicted_per_second || 0).toFixed(1)} t/s`;
      const acc = t.draft_n > 0 ? ` | DFlash ${((t.draft_n_accepted / t.draft_n) * 100).toFixed(0)}%` : "";
      const doneLine = `完了 (${ev.steps}step | ${tpsLbl} | TTFT ${(t.ttft_ms || 0).toFixed(0)}ms${acc})`;
      mReloadSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => appendMsg("info", doneLine));
      mRefreshState().catch(() => {});
      break;
    }
    case "turn_incomplete": {
      resetAssistantStream(true);
      activeTurnId = null;
      mUpdateTurnState("incomplete_response", ev.finish_reason || "incomplete");
      const t = ev.timings || {};
      const tpsLbl = t.timings_present ? `${(t.predicted_per_second || 0).toFixed(1)} t/s` : "t/s N/A";
      const fin = ev.finish_reason || "none";
      const warnLine = `⚠ 未完了 (${ev.reason} | finish=${fin} | ${ev.steps}step | ${tpsLbl})`;
      mReloadSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => appendMsg("err", warnLine));
      mRefreshState().catch(() => {});
      break;
    }
    case "turn_cancelled":
      resetAssistantStream(true);
      activeTurnId = null;
      mUpdateTurnState("cancelled");
      mReloadSnapshot(activeSessionId, true)
        .catch(() => {})
        .finally(() => appendMsg("info", `⏹ 中断しました: ${ev.reason || "cancelled"}`));
      mRefreshState().catch(() => {});
      break;
    case "info":
      appendMsg("info", ev.message);
      mRefreshState().catch(() => {});
      break;
    case "error":
      resetAssistantStream(true);
      activeTurnId = null;
      mUpdateTurnState("failed");
      appendMsg("err", ev.message);
      break;
  }
}

// ---------- User Actions ----------

let mPendingAttachments = [];

function mFmtBytes(n) {
  if (!n || n < 1024) return `${n || 0} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}

function mFileToBase64(file) {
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

function mRenderAttachBar() {
  const bar = document.getElementById("mAttachBar");
  if (!bar) return;
  if (!mPendingAttachments.length) {
    bar.style.display = "none";
    bar.innerHTML = "";
    return;
  }
  bar.style.display = "flex";
  bar.innerHTML = "";
  mPendingAttachments.forEach((item, idx) => {
    const att = item.attachment;
    const chip = document.createElement("div");
    chip.className = "m-attach-chip";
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
    label.textContent = `${att.filename} (${mFmtBytes(att.size_bytes)})`;
    chip.appendChild(label);

    const bAna = document.createElement("button");
    bAna.className = "m-btn xs sec";
    bAna.type = "button";
    bAna.textContent = "解析";
    bAna.onclick = () => {
      const clean = { ...(item.analysis || {}) };
      delete clean.image_data_url;
      appendMsg("info", `📎 ファイル解析: ${att.filename}\n${JSON.stringify(clean, null, 2).slice(0, 1500)}`);
    };
    chip.appendChild(bAna);

    const bLearn = document.createElement("button");
    bLearn.className = "m-btn xs ok";
    bLearn.type = "button";
    bLearn.textContent = att.learned_doc_id ? "登録済" : "知識登録";
    bLearn.title = "知識ベースへ登録（モデル重みは更新しません）";
    bLearn.disabled = Boolean(att.learned_doc_id);
    bLearn.onclick = () => mLearnAttachedItem(idx);
    chip.appendChild(bLearn);

    const bRm = document.createElement("button");
    bRm.className = "m-btn xs bad";
    bRm.type = "button";
    bRm.textContent = "✕";
    bRm.onclick = () => { mPendingAttachments.splice(idx, 1); mRenderAttachBar(); };
    chip.appendChild(bRm);
    bar.appendChild(chip);
  });
}

async function mHandleAttachFiles(fileList) {
  const files = Array.from(fileList || []);
  for (const f of files) {
    try {
      const b64 = await mFileToBase64(f);
      const res = await mFetch("/api/files/upload", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ filename: f.name, content_base64: b64, mime_type: f.type || undefined }),
      }).then((r) => r.json());
      if (!res.ok) {
        showToast(`添付失敗: ${res.error || "error"}`, "bad");
        continue;
      }
      mPendingAttachments.push({ attachment: res.attachment, analysis: res.analysis });
      showToast(`📎 添付完了: ${f.name}`, "ok");
    } catch (e) {
      showToast(`添付エラー: ${e.message || e}`, "bad");
    }
  }
  mRenderAttachBar();
}

async function mLearnAttachedItem(idx) {
  const item = mPendingAttachments[idx];
  if (!item?.attachment?.saved_name) return;
  const collection = document.getElementById("mRagCol")?.value.trim() || "default";
  const res = await mFetch("/api/files/learn", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ upload_name: item.attachment.saved_name, collection }),
  }).then((r) => r.json());
  if (!res.ok) {
    showToast(`知識登録失敗: ${res.error || "error"}`, "bad");
    return;
  }
  item.attachment.learned_doc_id = res.learned.doc_id;
  mRenderAttachBar();
  showToast(`📚 知識登録完了 (重み未変更): ${res.learned.chunk_count} chunks`, "ok");
  mLoadRag();
}

async function mLearnRagUploadedFiles(fileList) {
  const files = Array.from(fileList || []);
  const collection = document.getElementById("mRagCol")?.value.trim() || "default";
  for (const f of files) {
    try {
      const b64 = await mFileToBase64(f);
      const res = await mFetch("/api/files/upload", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ filename: f.name, content_base64: b64, mime_type: f.type || undefined, learn: true, collection }),
      }).then((r) => r.json());
      if (!res.ok) {
        showToast(`知識登録失敗 (${f.name}): ${res.error || "error"}`, "bad");
      } else if (res.learned) {
        showToast(`📚 知識登録完了 (${f.name}, 重み未変更): ${res.learned.chunk_count} chunks`, "ok");
      } else {
        showToast(`📎 解析完了 (${f.name})`, "ok");
      }
    } catch (e) {
      showToast(`エラー (${f.name}): ${e.message || e}`, "bad");
    }
  }
  mLoadRag();
}

function mSend() {
  const inp = document.getElementById("mPrompt");
  const text = inp.value.trim();
  const atts = mPendingAttachments.map((p) => p.attachment);
  if (!text && !atts.length) return;
  if (!ws || ws.readyState !== 1) {
    appendMsg("err", "WebSocket 再接続中です。数秒後にもう一度お試しください。");
    connectWs();
    return;
  }
  initialReplayed = true;
  const execSel = document.getElementById("mExecModeSel");
  ws.send(JSON.stringify({
    action: "send",
    text: text || "添付ファイルを解析して要点を報告してください。",
    session_id: activeSessionId,
    client_id: clientId,
    execution_mode: execSel ? execSel.value : undefined,
    attachments: atts,
  }));
  inp.value = "";
  inp.style.height = "auto";
  mPendingAttachments = [];
  mRenderAttachBar();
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

function mOpenKillModal() {
  const m = document.getElementById("mKillModal");
  if (m) m.style.display = "flex";
}

function mCloseKillModal() {
  const m = document.getElementById("mKillModal");
  if (m) m.style.display = "none";
}

async function mEmergencyCancelAll() {
  mCloseKillModal();
  try {
    const res = await mFetch("/api/system/cancel-all", { method: "POST" }).then((r) => r.json());
    showToast(`⏹ 全中断完了（${res.cancelled_turns ?? 0} 件）`, "ok");
  } catch (e) {
    showToast(`全中断失敗: ${e.message || e}`, "bad");
  }
}

async function mTriggerKill(mode) {
  mCloseKillModal();
  try {
    const res = await mFetch("/api/system/shutdown", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mode }),
    }).then((r) => r.json());
    if (ws) { try { ws.close(); } catch {} }
    const ov = document.getElementById("mKilledOverlay");
    const msg = document.getElementById("mKilledMsg");
    if (msg) {
      msg.textContent = mode === "all"
        ? `Agent と NINE-Core へ停止要求を送信しました（Core送信=${res.core_shutdown_sent ? "OK" : "未接続"}）。`
        : "NINE-Agent を停止しました。再開するには PC で Start-NINE-All.bat を実行してください。";
    }
    if (ov) ov.style.display = "flex";
  } catch (e) {
    showToast(`停止失敗: ${e.message || e}`, "bad");
  }
}

function mQuick(text) {
  document.getElementById("mPrompt").value = text;
  mSend();
}

function mQuickSwitch(text) {
  mTab("chat", document.getElementById("mTabChat"));
  mQuick(text);
}

function mTab(name, btn) {
  document.querySelectorAll(".m-tab").forEach((b) => b.classList.remove("active"));
  document.querySelectorAll(".m-view").forEach((v) => v.classList.remove("active"));
  if (btn) btn.classList.add("active");
  const view = document.getElementById(`view-${name}`);
  if (view) view.classList.add("active");
  if (name === "approvals") {
    mSyncApprovals(false).catch(() => {});
    renderPolicyUi();
    renderAlwaysTools();
    renderApprovalHistory();
  }
  if (name === "files") mLoadFiles(currentDir);
  if (name === "control") {
    mRefreshState();
    mLoadMemories();
    mLoadRag();
    mLoadSearchStatus();
    mLoadIntegrationsStatus();
    mLoadSessions();
    mLoadMobileInfo();
  }
}

function mShowSub(view, name, btn) {
  const prefix = `sub-${view}-`;
  document.querySelectorAll(`[id^="${prefix}"]`).forEach((p) => p.classList.remove("active"));
  document.querySelectorAll(".m-stab").forEach((b) => {
    if (b.closest(`#${view}`)) b.classList.remove("active");
  });
  if (btn) btn.classList.add("active");
  const pane = document.getElementById(`${prefix}${name}`);
  if (pane) pane.classList.add("active");
  if (view === "view-approvals" && name === "queue") mSyncApprovals(false).catch(() => {});
  if (view === "view-pc" && name === "windows") mLoadWindows();
}

function mShowCodeSub(name, btn) {
  const view = btn ? btn.closest(".m-view") : null;
  const scope = view || document;
  scope.querySelectorAll(".m-stab").forEach((b) => b.classList.remove("active"));
  scope.querySelectorAll(".m-subpane").forEach((p) => p.classList.remove("active"));
  if (btn) btn.classList.add("active");
  const pane = document.getElementById(`sub-${name}`);
  if (pane) pane.classList.add("active");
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
  showToast(r.message, r.ok ? "ok" : "bad");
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
  const r = await mFetch("/api/mode", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ mode }),
  }).then((x) => x.json());
  if (r.approval_mode) {
    currentApprovalMode = r.approval_mode;
    renderPolicyUi();
    renderApprovalsUI();
    appendMsg("info", `承認モードを ${r.approval_mode} に変更しました`);
    showToast(`承認モード: ${r.approval_mode}`, "ok");
  }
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

async function mLoadRag() {
  const qEl = document.getElementById("mRagSearch");
  const colEl = document.getElementById("mRagColSel");
  const listEl = document.getElementById("mRagList");
  const pillEl = document.getElementById("mRagCountPill");
  if (!listEl) return;
  const q = qEl ? qEl.value.trim() : "";
  const col = colEl ? colEl.value : "";
  const params = new URLSearchParams();
  if (q) params.set("q", q);
  if (col) params.set("collection", col);
  const r = await mFetch(`/api/rag?${params.toString()}`).then((x) => x.json());
  if (!r.ok) return;

  const st = r.stats || { document_count: 0, chunk_count: 0, collections: [] };
  if (pillEl) {
    pillEl.textContent = `${st.document_count} docs`;
    pillEl.className = st.document_count > 0 ? "m-pill ok" : "m-pill";
  }
  if (colEl) {
    const prev = colEl.value;
    colEl.innerHTML = `<option value="">すべて</option>` + (st.collections || []).map((c) =>
      `<option value="${escHtml(c.collection)}">${escHtml(c.collection)} (${c.document_count})</option>`
    ).join("");
    colEl.value = prev;
  }

  if (q) {
    listEl.innerHTML = (r.hits || []).map((h) => {
      const ico = h.source_type === "web" ? "🌐" : h.source_type === "local_file" ? "📁" : "📝";
      return `<div class="m-item">
        <div class="m-row" style="justify-content:space-between;">
          <b>${ico} ${escHtml(h.title)}</b>
          <span class="m-pill ok">${Number(h.score || 0).toFixed(2)}</span>
        </div>
        <div class="m-mono m-muted">${escHtml(h.collection)} • ${escHtml(h.source_uri)}</div>
        <div class="m-muted" style="margin-top:3px;">${escHtml((h.content || "").slice(0, 160))}</div>
      </div>`;
    }).join("") || `<div class="m-muted">該当する RAG 知識はありません</div>`;
  } else {
    listEl.innerHTML = (r.documents || []).map((d) => {
      const ico = d.source_type === "web" ? "🌐" : d.source_type === "local_file" ? "📁" : "📝";
      return `<div class="m-item">
        <div class="m-row" style="justify-content:space-between;">
          <b style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${ico} ${escHtml(d.title)}</b>
          <button class="m-btn xs bad" type="button" onclick="mDelRagDoc(${Number(d.id)})">×</button>
        </div>
        <div class="m-mono m-muted">${escHtml(d.collection)} • ${escHtml(d.chunk_count)}ch • ${escHtml(d.source_uri)}</div>
      </div>`;
    }).join("") || `<div class="m-muted">RAG はまだ空です</div>`;
  }
}

async function mIngestRagLocal() {
  const path = document.getElementById("mRagLocalPath").value.trim();
  const collection = document.getElementById("mRagCol").value.trim() || "default";
  if (!path) return;
  showToast(`📁 取込中: ${path}`);
  const r = await mFetch("/api/rag/ingest/local", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path, collection }),
  }).then((x) => x.json());
  if (!r.ok) {
    showToast(`取込失敗: ${r.error || "error"}`, "bad");
    return;
  }
  const rep = r.report || {};
  showToast(`📚 取込完了: 新規${rep.created} / 更新${rep.updated}`, "ok");
  mLoadRag();
}

async function mIngestRagWeb() {
  const url = document.getElementById("mRagWebUrl").value.trim();
  const collection = document.getElementById("mRagCol").value.trim() || "default";
  if (!url) return;
  showToast("🌐 Web ページを取込中...");
  const r = await mFetch("/api/rag/ingest/web", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ url, collection, follow_links: false, max_pages: 1 }),
  }).then((x) => x.json());
  if (!r.ok) {
    showToast(`Web 取込失敗: ${r.error || "error"}`, "bad");
    return;
  }
  document.getElementById("mRagWebUrl").value = "";
  const rep = r.report || {};
  showToast(`📚 Web 取込完了: 新規${rep.created} / 更新${rep.updated}`, "ok");
  mLoadRag();
}

async function mDelRagDoc(id) {
  await mFetch(`/api/rag/doc/${id}`, { method: "DELETE" });
  mLoadRag();
}

async function mLoadSessions() {
  const r = await mFetch("/api/sessions").then((x) => x.json());
  if (!activeSessionId && r.active) activeSessionId = r.active;
  const selected = activeSessionId || r.active;
  for (const s of (r.sessions || [])) {
    sessionTitles.set(s.id, s.title || s.id);
  }
  document.getElementById("mSessList").innerHTML = (r.sessions || []).map((s) => {
    const active = s.id === selected;
    const safeId = escJsStr(s.id);
    const hasAppr = Array.from(pendingApprovals.values()).some((a) => a.session_id === s.id);
    const flags = [
      hasAppr ? "⚠承認待ち" : "",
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
  if (r.title) sessionTitles.set(r.session_id, r.title);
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
  if (renderMessages) {
    initialReplayed = true;
    renderMobileHistory(r.messages || []);
  }
  // Sync ALL approvals across sessions (not just current session!)
  await mSyncApprovals(false);
  return true;
}

async function mResumeSession(id) {
  if (sessionBusy || !id || id === activeSessionId) return;
  sessionBusy = true;
  try {
    const ok = await mReloadSnapshot(id, true);
    if (ok) {
      await mLoadSessions();
      mTab("chat", document.getElementById("mTabChat"));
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
        resetAssistantStream(false);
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
    resetAssistantStream(false);
    document.getElementById("mChatLog").innerHTML = "";
    appendMsg("info", `新しいセッションを開始しました (${r.session_id})`);
    mLoadSessions();
    mTab("chat", document.getElementById("mTabChat"));
    renderApprovalsUI();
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
  if (Array.isArray(st.sessions)) {
    for (const s of st.sessions) {
      sessionTitles.set(s.id, s.title || s.id);
    }
  }
  if (typeof st.latest_seq === "number" && !initialReplayed) {
    lastSeq = Math.max(lastSeq, st.latest_seq);
  }
  const mTitle = document.getElementById("mActiveSessionTitle");
  if (mTitle) mTitle.textContent = st.session_title || st.session_id || "-";
  const mId = document.getElementById("mActiveSessionId");
  if (mId) mId.textContent = st.session_id || "-";
  document.getElementById("mWsSub").textContent =
    `${wsName} • ${st.execution_mode || "auto"} • ${st.approval_mode} • ${st.tool_count} tools`;
  if (st.approval_mode) {
    currentApprovalMode = st.approval_mode;
    renderPolicyUi();
  }
  const execSel = document.getElementById("mExecModeSel");
  if (execSel && st.execution_mode) execSel.value = st.execution_mode;
  mUpdateTurnState(st.turn_state || "idle");
  if (st.unsaved) {
    mShowPersistBanner(`⚠ セッション ${st.session_id} に未保存変更があります`);
  }
  if (Array.isArray(st.always_approved_tools)) {
    alwaysApprovedTools = st.always_approved_tools;
    renderAlwaysTools();
  }
  syncPendingApprovalSnapshot(st.all_pending_approvals || st.pending_approvals || []);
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

// Immediately recover approvals & WS whenever smartphone wakes from lock/background
function handlePhoneResume() {
  if (authRequired) return;
  if (!ws || ws.readyState !== 1) connectWs();
  mSyncApprovals(false).catch(() => {});
  mRefreshState().catch(() => {});
}
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") handlePhoneResume();
});
window.addEventListener("focus", handlePhoneResume);
window.addEventListener("online", handlePhoneResume);

async function bootMobile() {
  loadApprPrefs();
  await mRefreshState();
  mLoadSessions().catch(() => {});
  connectWs();
}

bootMobile().catch(() => {});
setInterval(() => {
  if (!authRequired && document.visibilityState === "visible") {
    mSyncApprovals(false).catch(() => {});
  }
}, 2500);
setInterval(() => {
  if (!authRequired && document.visibilityState === "visible") {
    mRefreshState().catch(() => {});
  }
}, 6000);
setInterval(updateApprovalCountdownsTick, 1000);


// ---------- Sept v1.0 Mobile Managers ----------

async function mLoadSeptManagers() {
  const skEl = document.getElementById("mSkillList");
  const exEl = document.getElementById("mExpList");
  try {
    const [sk, ex] = await Promise.all([
      mFetch("/api/skills").then((r) => r.json()),
      mFetch("/api/experiences").then((r) => r.json()),
    ]);
    if (skEl) {
      skEl.innerHTML = (sk.skills || []).map((s) =>
        `<div class="m-item"><div class="m-row" style="justify-content:space-between;"><b>🧩 ${escHtml(s.name)}</b><span class="m-pill">${escHtml(s.lifecycle)}</span></div><div class="m-muted">${escHtml(s.description)}</div></div>`
      ).join("") || `<div class="m-muted">登録スキルなし</div>`;
    }
    if (exEl) {
      exEl.innerHTML = (ex.experiences || []).slice(0, 8).map((it) => {
        const e = it.experience;
        return `<div class="m-item"><div class="m-row" style="justify-content:space-between;"><b>📈 #${Number(e.id)} ${escHtml(e.task)}</b><span class="m-pill">${escHtml(e.status)}</span></div><div class="m-muted">${escHtml((e.fix || e.result || "").slice(0, 100))}</div></div>`;
      }).join("") || `<div class="m-muted">経験記録なし</div>`;
    }
  } catch {}
  mLoadSearchStatus();
  mLoadIntegrationsStatus();
  mLoadHiveStatus();
}

async function mLoadIntegrationsStatus() {
  const box = document.getElementById("mIntegrationsBox");
  if (!box) return;
  try {
    const d = await mFetch("/api/integrations/status").then((r) => r.json());
    const eds = (d.unity?.editors || []).map((e) => escHtml(e.version)).join(", ") || "none";
    const srvs = Object.entries(d.mcp?.servers || {}).map(([name, h]) =>
      `<div class="m-item"><div class="m-row" style="justify-content:space-between;"><b>${escHtml(name)}</b><span class="m-pill">${escHtml(h.enabled ? h.state : "disabled")}</span></div><div class="m-muted">${escHtml(h.transport)} | ns=${escHtml(h.namespace)} | tools=${Number(h.tool_count || 0)}</div></div>`
    ).join("");
    const vis = d.vision?.vlm_active ? "VLM ON" : "OFF (機械計測OK)";
    box.innerHTML = `<div class="m-muted" style="margin-bottom:6px;">Unity: ${eds} | VCC(RO): ${Number(d.unity?.vcc_project_count || 0)} | Vision: ${vis} | Tools: ${Number(d.tool_count || 0)} | Skills: ${Number(d.skills_active || 0)}/${Number(d.skills_total || 0)}</div>${srvs}`;
  } catch (e) {
    box.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function mLoadSearchStatus() {
  const sumEl = document.getElementById("mSearchStatusSummary");
  const listEl = document.getElementById("mSearchStatusList");
  if (!listEl) return;
  try {
    const d = await mFetch("/api/search/status").then((r) => r.json());
    if (sumEl) {
      const fb = d.fallback_active ? " | ⚠ フォールバック稼働" : "";
      sumEl.textContent = `有効: ${d.configured_count || 0} / 正常: ${d.healthy_count || 0}${fb}`;
    }
    listEl.innerHTML = (d.providers || []).map((p) => {
      const stCls = !p.configured ? "" : (p.circuit_state === "open" ? "bad" : (p.circuit_state === "half_open" ? "warn" : "ok"));
      const stLbl = !p.configured ? "未設定" : (p.circuit_state === "open" ? "遮断中" : (p.circuit_state === "half_open" ? "再試行待" : "正常/待機"));
      const lat = p.last_latency_ms != null ? `${p.last_latency_ms}ms` : "-";
      const okAt = p.last_success_at ? String(p.last_success_at).slice(11, 19) : "-";
      const errHtml = p.last_error_kind
        ? `<div class="m-muted" style="color:var(--bad);word-break:break-word;">${escHtml(p.last_error_kind)}: ${escHtml((p.last_error_message || "").slice(0, 100))}</div>`
        : "";
      return `<div class="m-item">
        <div class="m-row" style="justify-content:space-between;"><b>${escHtml(p.display_name)}</b><span class="m-pill ${stCls}">${escHtml(stLbl)}</span></div>
        <div class="m-muted">${escHtml(p.cost_tier)} | 成功:${escHtml(okAt)} | ${escHtml(lat)} | 件:${Number(p.last_result_count || 0)} | req=${Number(p.total_requests || 0)}</div>
        ${errHtml}
      </div>`;
    }).join("") || `<div class="m-muted">プロバイダ情報なし</div>`;
  } catch (e) {
    if (sumEl) sumEl.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function mLoadHiveStatus() {
  const box = document.getElementById("mHiveStatusBox");
  const sel = document.getElementById("mHiveModeSelect");
  if (!box) return;
  try {
    const d = await mFetch("/api/hive/status").then((r) => r.json());
    if (sel && d.active_mode) sel.value = d.active_mode;
    const sc = d.scheduler || {};
    const teamsHtml = (d.teams || []).slice(0, 4).map((t) => {
      const tid = escHtml(t.team_id);
      const btns = (t.state === "running" || t.state === "paused")
        ? `<button class="m-btn xs sec" type="button" onclick="mHiveAct('${tid}','${t.state === "paused" ? "resume" : "pause"}')">${t.state === "paused" ? "再開" : "停止"}</button> <button class="m-btn xs bad" type="button" onclick="mHiveAct('${tid}','cancel')">中止</button>`
        : "";
      return `<div class="m-item"><div class="m-row" style="justify-content:space-between;"><b>${tid}</b><span class="m-pill">${escHtml(t.state)}</span></div><div class="m-muted">${escHtml(t.mode)} | ${Number(t.tasks_done||0)}/${Number(t.tasks_total||0)} | tok=${Number(t.total_tokens||0)}</div><div class="m-muted">${escHtml(String(t.goal||"").slice(0,70))}</div>${btns}</div>`;
    }).join("") || `<div class="m-muted">チーム履歴なし</div>`;
    box.innerHTML = `<div class="m-muted" style="margin-bottom:4px;">slots=${Number(d.parallel_slots||1)} | queue=${Number(sc.queue_depth||0)} | active=${Number(d.active_teams||0)}</div>${teamsHtml}`;
  } catch (e) {
    box.textContent = `取得エラー: ${e.message || e}`;
  }
}

async function mSetHiveMode(mode) {
  try {
    await mFetch("/api/hive/mode", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ mode }) });
    mLoadHiveStatus();
  } catch (e) { alert(`失敗: ${e.message || e}`); }
}

async function mRunHiveGoal() {
  const inp = document.getElementById("mHiveGoalInput");
  const sel = document.getElementById("mHiveModeSelect");
  const goal = (inp?.value || "").trim();
  if (!goal) return;
  try {
    await mFetch("/api/hive/teams/run", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ goal, mode: sel?.value || "auto" }) });
    if (inp) inp.value = "";
    setTimeout(mLoadHiveStatus, 300);
  } catch (e) { alert(`失敗: ${e.message || e}`); }
}

async function mHiveAct(teamId, action) {
  try {
    await mFetch(`/api/hive/teams/${encodeURIComponent(teamId)}/${action}`, { method: "POST" });
    mLoadHiveStatus();
  } catch (e) { alert(`失敗: ${e.message || e}`); }
}

setTimeout(() => { if (!authRequired) mLoadSeptManagers(); }, 2000);
