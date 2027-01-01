// Sept desktop. Drafts, private notes and Markdown buffers never go to web storage.
const Desk = (() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const box = $("promptInput"),
    dialog = $("deskDialog");
  const rooms = ["雑談", "開発", "ものづくり", "余暇"];
  const effortLabels = {
    "": "思考 · 標準",
    default: "Core 既定",
    none: "なし (none)",
    off: "なし (off)",
    low: "低",
    medium: "中",
    high: "高",
    xhigh: "最高",
  };
  const policyLabels = {
    "": "承認 · ホスト設定",
    ask: "毎回確認",
    suggest: "読取のみ自動",
    "auto-edit": "編集まで自動",
    "full-auto": "全自動を希望",
  };
  const drafts = new Map(),
    uploads = new WeakMap();
  let current = null,
    scope = "",
    room = "",
    catalog = [],
    host = {},
    queued = null;
  let prefs = {},
    places = {},
    tasks = [],
    modalOwner,
    expanded = false;
  function el(tag, text, cls) {
    const node = document.createElement(tag);
    if (text != null) node.textContent = text;
    if (cls) node.className = cls;
    return node;
  }
  function row(...nodes) {
    const r = el("div", null, "desk-row");
    r.append(...nodes);
    return r;
  }
  function btn(label, handler, primary = false) {
    const b = el("button", label, "btn sm" + (primary ? "" : " sec"));
    b.type = "button";
    b.onclick = () =>
      Promise.resolve()
        .then(handler)
        .catch((e) => status(String(e.message || e)));
    return b;
  }
  function field(label, control) {
    const f = el("label", null, "desk-field");
    f.append(el("span", label), control);
    return f;
  }
  function check(label, value, fn) {
    const wrap = el("label", null, "desk-check"),
      c = el("input");
    c.type = "checkbox";
    c.checked = value;
    c.onchange = () => fn(c.checked);
    wrap.append(c, document.createTextNode(label));
    return wrap;
  }
  function choices(control, options, key) {
    control.replaceChildren();
    for (const [value, label] of Object.entries(options)) control.add(new Option(label, value));
    control.value = Object.hasOwn(options, key) ? key : Object.keys(options)[0];
    return control;
  }
  const hint = (t) => el("p", t, "muted");
  function status(text = "") {
    const bar = dialog.open ? $("deskAlert") : $("deskStatus");
    bar.hidden = !text;
    bar.textContent = text;
  }
  function modal(title) {
    modalOwner = current;
    const h = el("h2", title);
    h.id = "deskHeading";
    const alert = el("div");
    alert.id = "deskAlert";
    alert.hidden = true;
    alert.setAttribute("role", "alert");
    const body = el("section", null, "desk-page");
    const head = row(
      h,
      btn("閉じる", () => dialog.close()),
    );
    head.classList.add("desk-head");
    dialog.replaceChildren(head, alert, body);
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    return body;
  }
  dialog.addEventListener("close", () => {
    if (!dialog.open) dialog.replaceChildren();
  });
  function load(key, fallback) {
    try {
      return JSON.parse(localStorage.getItem(scope + key)) ?? fallback;
    } catch {
      return fallback;
    }
  }
  function save(key, value) {
    try {
      localStorage.setItem(scope + key, JSON.stringify(value));
    } catch {
      status("端末に保存できません。今の画面でのみ有効です。");
    }
  }
  function draft(sid) {
    if (!drafts.has(sid))
      drafts.set(sid, {
        body: "",
        note: "",
        md: "",
        files: [],
        effort: prefs.effort || "",
        policy: prefs.policy || "",
        tools: null,
        cap: prefs.cap || null,
        omit: false,
        pinned: null,
        templates: [],
      });
    return drafts.get(sid);
  }
  function time(ts) {
    if (!ts || !Number.isFinite(Date.parse(ts)) || prefs.clock === "off") return "";
    return new Date(ts).toLocaleString("ja-JP", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hourCycle: "h23",
      timeZone: prefs.clock === "device" ? undefined : "Asia/Tokyo",
    });
  }
  function stamp(target, ts, who) {
    if (target.dataset.stamped) return;
    target.dataset.stamped = "yes";
    const head = el("div", null, "desk-by");
    if (who) head.append(el("b", who));
    const clock = el("time", time(ts));
    if (ts) {
      clock.dateTime = ts;
      clock.title = ts;
    }
    head.append(clock);
    target.prepend(head);
  }
  const authors = {
    nine: "ナイン",
    ナイン: "ナイン",
    セプト: "セプト",
    sept: "セプト",
    az: "アズ",
    アズ: "アズ",
    antigravity: "Antigravity",
    codex: "Codex",
    blossom: "Blossom",
    dot: "dot",
  };
  function parts(text) {
    const runs = [];
    let fence = "",
      previous = "";
    for (const line of text.split(/\r?\n/)) {
      const delim = /^ {0,3}(\x60{3,}|~{3,})/.exec(line);
      let author = "アズ",
        quote = false,
        body = line;
      if (fence || delim) {
        if (!fence) fence = delim[1];
        else if (delim && delim[1].startsWith(fence) && !line.slice(delim[0].length).trim()) fence = "";
        previous = "";
      } else {
        const block = /^\s*>[ \t]?/.exec(line);
        const rest = block ? line.slice(block[0].length) : line;
        const prefix = /^\s*(?:([^\s:：]+)[ \t]*[:：]|【([^【】]{1,36})】[：:]?)[ \t]*/.exec(rest);
        const id = prefix && (prefix[1] || prefix[2]).trim().toLowerCase();
        const named = id && Object.hasOwn(authors, id) ? authors[id] : "";
        const src = /^【(RAG|記憶)】/.exec(rest);
        if (block || named) {
          author = named || src?.[1] || previous || "出典未記載";
          quote = !!block || author !== "アズ";
          body = named ? rest.slice(prefix[0].length) : rest;
        }
        previous = block ? author : "";
      }
      const last = runs.at(-1);
      if (last && last.author === author && last.quote === quote) last.body += "\n" + body;
      else runs.push({ author, quote, body });
    }
    return runs.filter((v) => v.quote || v.body.trim());
  }
  function attribution(target, text, compact = false) {
    for (const p of parts(text)) {
      const wrap = el("div", null, p.quote ? "desk-cite" : "desk-line");
      wrap.append(
        el("b", p.author + (p.quote ? " の引用" : "")),
        el("span", compact ? p.body.slice(0, 100) : p.body),
      );
      target.append(wrap);
    }
  }
  function user(text, ts) {
    const div = appendMsg("user", "");
    if (parts(text).some((p) => p.quote)) attribution(div, text);
    else div.textContent = text;
    stamp(div, ts, "アズ");
    return div;
  }
  function activate(id) {
    if (id === current) return id;
    if (current && drafts.has(current)) {
      const old = drafts.get(current);
      old.body = box.value;
      old.files = pendingAttachments;
      if (old.popup && !old.popup.closed) old.popup.close();
    }
    if (dialog.open) dialog.close();
    if (queued) queued = null; // A scheduled send cannot survive a destination change.
    current = id;
    activeTurnId = null;
    status();
    const d = draft(id);
    box.value = d.body;
    pendingAttachments = d.files;
    renderAttachBar();
    choices($("draftEffort"), effortLabels, d.effort);
    choices($("draftPolicy"), policyLabels, d.policy);
    $("queueBtn").textContent = "次の依頼に予約";
    draw();
    return id;
  }
  function forget(id) {
    tasks = tasks.filter((t) => t.sid !== id);
    save("plans", tasks);
    const d = drafts.get(id);
    if (d?.popup && !d.popup.closed) d.popup.close();
    drafts.delete(id);
    delete places[id];
    save("rooms", places);
  }
  function draw() {
    const d = draft(current);
    d.body = box.value;
    $("toolPicker").textContent =
      d.tools === null
        ? "ツール · 自動"
        : d.tools.length
          ? "ツール " + d.tools.length + " 件"
          : "ツールなし";
    $("roomTag").textContent = "# " + (places[current] || "未分類");
    $("draftStats").textContent =
      "無記名はアズ ・ " + box.value.length + " 字" + (uploads.get(pendingAttachments) ? " ・ 添付中" : "");
    const preview = $("byline");
    preview.replaceChildren();
    preview.hidden = !parts(box.value).some((p) => p.quote);
    if (!preview.hidden) attribution(preview, box.value, true);
  }
  function hostState(st) {
    if (scope !== "sept.ui1." + st.workspace + ".") {
      scope = "sept.ui1." + st.workspace + ".";
      places = load("rooms", {});
      prefs = load("prefs", {});
      tasks = load("plans", []);
    }
    host = st;
    if (current === st.session_id && st.active_turn_id) activeTurnId = st.active_turn_id;
    if (st.sessions) renderSessionList({ sessions: st.sessions, active: st.session_id });
    $("inboxCount").textContent = st.all_pending_approvals?.length || "";
    document.querySelector(".host-menu summary").textContent =
      (st.execution_mode || "auto") + " ／ " + (st.approval_mode || "") + " ▾";
    tick();
  }
  function upload(owner, n) {
    uploads.set(owner, Math.max(0, (uploads.get(owner) || 0) + n));
    draw();
  }
  function editor(show) {
    expanded = show;
    document.querySelector(".center-pane").classList.toggle("expanded", show);
    $("editorBtn").setAttribute("aria-pressed", String(show));
    box.placeholder = show
      ? prefs.sendConfirm === "never"
        ? "原稿を編集　Ctrl+Enter で送信"
        : "原稿を編集　Ctrl+Enter で送信確認"
      : "セプトに依頼する　Shift+Enter で改行";
    box.focus();
  }
  function insert(text, replace = false) {
    if (!text) return;
    const a = box.selectionStart,
      b = replace ? box.selectionEnd : a;
    const before = a && box.value[a - 1] !== "\n" ? "\n" : "";
    const after = b < box.value.length && box.value[b] !== "\n" ? "\n" : "";
    box.setRangeText(before + text + after, a, b, "end");
    draw();
    box.focus();
  }
  function quote() {
    const body = modal("引用を追加");
    const who = choices(
      el("select"),
      Object.fromEntries(
        [...new Set(Object.values(authors))].filter((s) => s !== "アズ").map((s) => [s, s]),
      ),
      "ナイン",
    );
    const text = el("textarea");
    text.rows = 7;
    text.value = box.value.slice(box.selectionStart, box.selectionEnd);
    body.append(
      field("発言者", who),
      field("引用する本文", text),
      hint("選択した範囲を置き換えます。各行に発言者を明記します。"),
      btn(
        "原稿に挿入",
        () => {
          if (!text.value.trim()) return status("引用する本文を入力してください。");
          dialog.close();
          insert(
            text.value
              .split("\n")
              .map((line) => "> " + who.value + "：" + line)
              .join("\n"),
            true,
          );
        },
        true,
      ),
    );
    text.focus();
  }
  function showArea(area) {
    const panel = document.querySelector(".right-pane");
    panel.classList.add("open");
    const tab = area === "memory" ? 1 : 2;
    switchRightPane(area, panel.querySelectorAll(".ptab")[tab]);
    $(area === "memory" ? "memSearch" : "ragSearch").focus();
  }
  function channel() {
    return room;
  }
  function place(id, group) {
    if (group && rooms.includes(group)) places[id] = group;
    else delete places[id];
    save("rooms", places);
  }
  function paintRooms() {
    const holder = $("roomList");
    holder.replaceChildren();
    for (const r of ["", ...rooms]) {
      const b = btn("#  " + (r || "すべて"), () => {
        room = r;
        paintRooms();
        renderSessionList({ sessions: catalog, active: current });
      });
      b.setAttribute("aria-pressed", String(room === r));
      holder.append(b);
    }
  }
  function threads(data) {
    catalog = data.sessions || [];
    const q = $("threadSearch").value.trim().toLowerCase();
    return catalog.filter(
      (s) => (!room || places[s.id] === room) && (s.id + " " + s.title).toLowerCase().includes(q),
    );
  }
  function move() {
    if (!current) return;
    const body = modal("スレッドを移動");
    body.append(hint("この端末での分類だけを変更します。"));
    for (const r of ["", ...rooms])
      body.append(
        btn(
          "# " + (r || "未分類"),
          () => {
            place(current, r);
            room = r;
            dialog.close();
            paintRooms();
            draw();
            renderSessionList({ sessions: catalog, active: current });
          },
          r === (places[current] || ""),
        ),
      );
  }
  function inbox() {
    const body = modal("アズ宛て");
    const items = [...allPendingApprovals.values()];
    body.append(hint("承認待ち " + items.length + " 件 ・ 操作の可否は元のスレッドで選択します。"));
    for (const a of items)
      body.append(
        btn((desktopSessionTitles.get(a.session_id) || a.session_id) + " ／ " + a.tool_name, async () => {
          dialog.close();
          await switchSession(a.session_id);
          renderDesktopApprovals();
        }),
      );
    for (const s of catalog.filter(
      (s) =>
        s.unsaved ||
        ["interrupted", "failed", "incomplete_response", "awaiting_user"].includes(s.turn_state),
    ))
      body.append(
        btn((s.unsaved ? "未保存" : s.turn_state) + "　" + (s.title || s.id), () => {
          dialog.close();
          return switchSession(s.id);
        }),
      );
  }

  // No markup execution or remote media in private previews, including pasted Markdown.
  function renderMd(out, raw) {
    out.replaceChildren();
    let code = null;
    for (const line of raw.split("\n")) {
      if (/^\s*(\x60{3}|~~~)/.test(line)) {
        if (code) code = null;
        else {
          code = el("pre", "");
          out.append(code);
        }
        continue;
      }
      if (code) {
        code.append(line + "\n");
        continue;
      }
      const h = /^(#{1,4})\s+/.exec(line);
      const quote = /^>\s?/.exec(line);
      const block = el(h ? "h" + Math.min(4, h[1].length + 1) : quote ? "blockquote" : "div");
      const text = line.slice((h || quote)?.[0]?.length || 0).replace(/^\s*[-*] /, "• ");
      for (const part of text.split(/(\*\*[^*]+\*\*|\x60[^\x60]+\x60)/)) {
        if (/^\*\*.+\*\*$/.test(part)) block.append(el("strong", part.slice(2, -2)));
        else if (/^\x60.+\x60$/.test(part)) block.append(el("code", part.slice(1, -1)));
        else block.append(part);
      }
      if (!text) block.append(el("br"));
      out.append(block);
    }
  }
  function reviewInsert(text, back, onAccept, label = "原稿に挿入") {
    if (!text.trim()) return status("先に内容を選択してください。");
    const body = modal("挿入する範囲を確認");
    const sid = current;
    body.append(
      hint(
        "宛先　" +
          (desktopSessionTitles.get(sid) || sid) +
          "　／　" +
          text.length +
          " 字 ・ まだ送信しません。",
      ),
      el("pre", text, "desk-read"),
      row(
        btn("戻る", back),
        btn(
          label,
          () => {
            if (sid !== current) return;
            dialog.close();
            onAccept(text);
          },
          true,
        ),
      ),
    );
  }
  function sourceText(hit, kind) {
    return (
      "【" +
      kind +
      "】" +
      (hit.title || "") +
      (hit.source_uri ? " ／ " + hit.source_uri : "") +
      "\n" +
      (hit.content || "")
    )
      .split(/\r?\n/)
      .map((s) => "> " + s)
      .join("\n");
  }
  function citeToNote(text) {
    const d = draft(current);
    d.note += (d.note ? "\n\n" : "") + text;
    note();
  }
  function citations(holder, hits, kind) {
    holder.querySelectorAll(".item").forEach((card, i) => {
      if (!hits[i]?.content) return;
      const text = sourceText(hits[i], kind);
      card.append(
        row(
          btn("原稿に引用", () => reviewInsert(text, () => dialog.close(), insert)),
          btn("ノートへ", () => citeToNote(text)),
        ),
      );
    });
  }
  function searchNotes() {
    const body = modal("RAG からノートに引用");
    const q = el("input"),
      hits = el("div", null, "desk-stack");
    q.type = "search";
    q.placeholder = "検索キーワード";
    let run = 0;
    const search = async () => {
      const key = q.value.trim();
      if (!key) return;
      const ticket = ++run;
      hits.textContent = "検索中…";
      const data = await apiFetch("/api/rag?q=" + encodeURIComponent(key)).then((r) => r.json());
      if (ticket !== run || !body.isConnected) return;
      hits.replaceChildren();
      if (!data.hits?.length) hits.textContent = data.error || "該当なし";
      for (const hit of data.hits || []) {
        const text = sourceText(hit, "RAG");
        hits.append(
          btn(text.slice(0, 140), () => reviewInsert(text, searchNotes, citeToNote, "ノートへ引用")),
        );
      }
    };
    q.onkeydown = (e) => {
      if (e.key === "Enter" && !e.isComposing) {
        e.preventDefault();
        search().catch((e) => status(e.message));
      }
    };
    body.append(
      hint("検索欄のキーワードだけをAgentに送ります。"),
      row(q, btn("検索", search), btn("戻る", note)),
      hits,
    );
    q.focus();
  }
  function note() {
    const d = draft(current),
      body = modal("作戦ノート　／　アズ専用");
    const ta = el("textarea"),
      md = el("div", null, "desk-read"),
      list = el("div", null, "desk-stack");
    ta.rows = 11;
    ta.value = d.note;
    ta.spellcheck = false;
    ta.autocomplete = "off";
    ta.id = "privateNote";
    ta.placeholder = "ここで考えを整理。原稿に移す部分だけ選んでください。";
    ta.oninput = () => (d.note = ta.value);
    md.hidden = list.hidden = true;
    const selected = () => ta.value.slice(ta.selectionStart, ta.selectionEnd);
    const take = () => reviewInsert(selected(), note, insert);
    const pick = () => {
      const chunks = d.note.split(/\n[ \t]*\n+/).filter((t) => t.trim());
      const use = new Set();
      list.replaceChildren();
      for (const [i, t] of chunks.entries())
        list.append(check(t, false, (on) => (on ? use.add(i) : use.delete(i))));
      list.append(
        btn(
          "段落を確認",
          () => reviewInsert(chunks.filter((_, i) => use.has(i)).join("\n\n"), note, insert),
          true,
        ),
      );
      list.hidden = false;
      ta.hidden = md.hidden = true;
    };
    const area = row(
      btn("編集", () => {
        ta.hidden = false;
        md.hidden = list.hidden = true;
        ta.focus();
      }),
      btn("プレビュー", () => {
        renderMd(md, d.note);
        md.hidden = false;
        ta.hidden = list.hidden = true;
      }),
      btn("段落を選択", pick),
      btn("RAG から引用", searchNotes),
    );
    body.append(
      hint(
        "このタブの「" +
          (desktopSessionTitles.get(current) || current) +
          "」専用。再読み込みで消えます。記憶・RAG への登録や送信はありません。",
      ),
      area,
      ta,
      md,
      list,
      row(
        btn(
          "選択範囲を確認",
          () => {
            if (!ta.hidden) take();
            else status("編集に戻って範囲を選択してください。");
          },
          true,
        ),
        btn("ノートを消去", () => {
          if (confirm("このノートを消去しますか？")) {
            d.note = "";
            note();
          }
        }),
      ),
    );
    ta.focus();
  }
  function markdown() {
    const owner = current,
      d = draft(owner);
    if (d.popup && !d.popup.closed) {
      d.popup.focus();
      return;
    }
    const popup = window.open("", "_blank", "popup,width=940,height=690,resizable=yes");
    let page, container;
    if (popup) {
      d.popup = popup;
      page = popup.document;
      page.documentElement.lang = "ja";
      page.title = "Sept ｜ Markdown ・ " + (desktopSessionTitles.get(owner) || owner);
      const css = page.createElement("link");
      css.rel = "stylesheet";
      css.href = new URL("/styles.css", location.href).href;
      page.head.append(css);
      page.body.className = "desk-popup";
      container = page.body;
      container.append(el("h2", page.title));
    } else {
      container = modal("Markdown ・ 同じ画面で編集");
      page = document;
    }
    const ta = el("textarea"),
      render = el("div", null, "desk-read"),
      file = el("input"),
      panes = el("div", null, "desk-panes");
    ta.className = "md-source";
    ta.value = d.md;
    ta.placeholder = "Markdown を入力";
    ta.spellcheck = false;
    const sync = () => {
      d.md = ta.value;
      renderMd(render, d.md);
    };
    ta.oninput = sync;
    file.type = "file";
    file.accept = ".md,.markdown,.txt";
    file.setAttribute("aria-label", "ローカル Markdown 読み込み");
    file.onchange = async () => {
      const picked = file.files[0];
      if (!picked) return;
      if (picked.size > 262144) return page.defaultView.alert("読み込みは 256 KiB までです。");
      const raw = await picked.text();
      if (current !== owner) return;
      ta.setRangeText(raw, ta.selectionStart, ta.selectionEnd, "end");
      sync();
    };
    const add = () => {
      if (current !== owner || !drafts.has(owner)) return;
      const v =
        ta.selectionStart !== ta.selectionEnd
          ? ta.value.slice(ta.selectionStart, ta.selectionEnd)
          : ta.value;
      if (!v.trim()) return;
      if (popup) popup.close();
      reviewInsert(v, markdown, insert);
    };
    panes.append(ta, render);
    sync();
    container.append(
      hint(
        "左で編集、右で簡易プレビュー。選択がない場合は全文を確認します。画像の取得やファイルのアップロードは行いません。",
      ),
      panes,
      row(file, btn("挿入前に確認", add, true)),
    );
    ta.focus();
  }
  function templates() {
    const d = draft(current),
      body = modal("テンプレート");
    const list = [
      [
        "静的調査",
        "## 調査対象\n\n## 制約\nファイルを変更せず、ビルドやテストは実行しない。\n\n## 報告\n根拠の行番号と未確認事項を分けて報告。",
      ],
      [
        "レビュー依頼",
        "## 目的\n変更内容をレビューしてください。\n\n## 確認事項\n- 要件との一致\n- 既存機能への影響\n- 未検証事項",
      ],
      ["制作依頼", "## 作りたいもの\n\n## 寸法・素材\n\n## 納品条件\n- 原本と成果物\n- 寸法検証の結果"],
      ...d.templates,
    ];
    for (const [title, text] of list) body.append(btn(title, () => reviewInsert(text, templates, insert)));
    const name = el("input");
    name.placeholder = "テンプレート名";
    name.maxLength = 48;
    if (d.previous)
      body.append(btn("直前の送信本文を戻す", () => reviewInsert(d.previous.body, templates, insert)));
    body.append(
      hint("本文だけをこのタブ・スレッド内で再利用します。実行権限は変わりません。"),
      row(
        name,
        btn("原稿本文を保存", () => {
          if (name.value.trim() && box.value.trim()) {
            d.templates.push([name.value, box.value]);
            templates();
          }
        }),
      ),
    );
  }
  async function tools() {
    const d = draft(current),
      body = modal("使用ツールを選択");
    body.append(hint("ツールを読み込み中…"));
    const data = await apiFetch("/api/tools").then((r) => r.json());
    if (!body.isConnected) return;
    if (!Array.isArray(data.tools)) return status("ツール一覧を取得できませんでした。");
    const all = data.tools.map((t) => t.function);
    const selected = new Set(d.tools || []),
      filter = el("input"),
      list = el("div", null, "desk-stack");
    const count = el("b");
    filter.placeholder = "名前・説明を検索";
    const paint = () => {
      count.textContent = selected.size + " 件選択";
      list.replaceChildren();
      for (const item of all.filter((t) =>
        (t.name + " " + t.description).toLowerCase().includes(filter.value.trim().toLowerCase()),
      )) {
        const entry = check(item.name, selected.has(item.name), (on) => {
          if (on) selected.add(item.name);
          else selected.delete(item.name);
          count.textContent = selected.size + " 件選択";
        });
        entry.append(el("small", item.description, "muted"));
        list.append(entry);
      }
    };
    filter.oninput = paint;
    paint();
    body.replaceChildren(
      hint("選択したツール名だけを許可します。空の選択は全禁止。会話モードでは常に全禁止です。"),
      row(filter, count),
      row(
        btn("自動選択に戻す", () => {
          d.tools = null;
          draw();
          dialog.close();
        }),
        btn("すべて外す", () => {
          selected.clear();
          paint();
        }),
        btn(
          "選択を適用",
          () => {
            d.tools = [...selected];
            draw();
            dialog.close();
          },
          true,
        ),
      ),
      list,
    );
    filter.focus();
  }
  function settings() {
    const body = modal("設定　／　このブラウザー");
    const clock = choices(
      el("select"),
      { jst: "日本時間", device: "端末時刻", off: "非表示" },
      prefs.clock || "jst",
    );
    const effort = choices(el("select"), effortLabels, prefs.effort || "");
    const mode = choices(el("select"), policyLabels, prefs.policy || "");
    const enter = choices(
      el("select"),
      { enter: "Enter で送信", ctrl: "Ctrl + Enter で確認" },
      prefs.enter || "enter",
    );
    const sendConfirm = choices(
      el("select"),
      {
        auto: "現行（条件付きで確認）",
        always: "常に確認する（オン）",
        never: "確認しない（オフ）",
      },
      prefs.sendConfirm || "auto",
    );
    const cap = el("input");
    cap.type = "number";
    cap.min = "1";
    cap.max = host.step_limit;
    cap.value = prefs.cap || host.step_limit;
    body.append(
      field("チャットとコンテキストの時刻", clock),
      field("通常入力", enter),
      field("チャット送信前の確認", sendConfirm),
      field("初期の思考深度", effort),
      field("初期の承認レベル", mode),
      field("初期ステップ上限", cap),
      hint("初期値は新しいスレッドの原稿に適用します。承認レベルはホストの制限を超えません。"),
      hint("送信確認をオフにしても、「送信前に確認」ボタン・途中指示・次の依頼の予約では確認画面を表示します。"),
      el("b", "NINE-Core ・ 接続中の構成"),
      hint(
        [host.model, host.execution_mode, host.approval_mode, "上限 " + host.step_limit + " step"].join(
          " ／ ",
        ),
      ),
      hint("エンジン切替は既存の上部メニューから実行します。ここでは再起動しません。"),
      btn(
        "保存",
        () => {
          if (!cap.reportValidity() || !cap.value) return;
          prefs = {
            clock: clock.value,
            effort: effort.value,
            policy: mode.value,
            enter: enter.value,
            sendConfirm: sendConfirm.value,
            cap: Number(cap.value),
          };
          save("prefs", prefs);
          dialog.close();
          for (const node of document.querySelectorAll("time[datetime]"))
            node.textContent = time(node.dateTime);
          status("設定を保存しました。ツール履歴の時刻は次の同期で更新されます。");
        },
        true,
      ),
    );
  }
  function options() {
    const d = draft(current),
      body = modal("この原稿の実行設定");
    const cap = el("input");
    cap.type = "number";
    cap.min = 1;
    cap.max = host.step_limit;
    cap.value = d.cap || host.step_limit;
    const budget = el("input");
    budget.type = "number";
    budget.min = 0;
    budget.max = host.pinned_limit;
    budget.value = d.pinned ?? host.pinned_limit;
    let omit = d.omit;
    body.append(
      field("ステップ上限（ホスト上限 " + host.step_limit + "）", cap),
      field("固定記憶の予算（概算トークン）", budget),
      check("固定記憶を今回のシステム指示に追加しない", omit, (on) => (omit = on)),
      hint("既存の会話にある内容や、選択した検索ツールの結果は対象外です。"),
      btn(
        "適用",
        () => {
          if (cap.reportValidity() && cap.value && budget.reportValidity() && budget.value) {
            d.cap = Number(cap.value);
            d.pinned = Number(budget.value);
            d.omit = omit;
            dialog.close();
          }
        },
        true,
      ),
    );
  }

  function taskList(filter = "open") {
    const body = modal("タスク一覧");
    body.append(
      row(
        ...Object.entries({ open: "未完了", all: "すべて", done: "完了", plan: "予定" }).map(([k, t]) =>
          btn(t, () => taskList(k), k === filter),
        ),
        btn("＋ 新しい依頼", async () => {
          dialog.close();
          await newSession();
          editor(true);
        }),
        btn("＋ 予定", plan),
      ),
    );
    const states = {
      running: "進行中",
      completed: "完了",
      interrupted: "中断",
      executing_tool: "ツール実行中",
      waiting_for_approval: "承認待ち",
      queued: "待機中",
      failed: "失敗",
      incomplete_response: "未完了",
      cancelled: "キャンセル",
      awaiting_user: "返答待ち",
      idle: "待機",
    };
    let total = 0;
    if (filter === "plan") {
      body.append(
        hint(
          "このタブが開いている間の確認用リマインダー。予定名と日時を端末に保存し、期限が来たら表示します。自動実行はしません。",
        ),
      );
      for (const item of tasks) {
        const card = el("div", null, "desk-task");
        card.append(
          el("b", item.title),
          hint(
            new Date(item.next).toLocaleString("ja-JP") +
              " ・ " +
              { once: "一度", day: "毎日", week: "毎週" }[item.repeat],
          ),
          row(
            btn("対象を開く", async () => {
              dialog.close();
              await switchSession(item.sid);
            }),
            btn("確認済み", () => {
              if (item.repeat === "once") tasks = tasks.filter((t) => t !== item);
              else {
                const dt = new Date(item.next);
                do {
                  dt.setDate(dt.getDate() + (item.repeat === "day" ? 1 : 7));
                } while (+dt <= Date.now());
                item.next = +dt;
              }
              save("plans", tasks);
              taskList(filter);
              tick();
            }),
            btn("削除", () => {
              tasks = tasks.filter((t) => t !== item);
              save("plans", tasks);
              taskList(filter);
              tick();
            }),
          ),
        );
        body.append(card);
        total++;
      }
    } else
      for (const s of catalog) {
        const done = s.turn_state === "completed";
        if ((filter === "open" && done && !s.unsaved) || (filter === "done" && !done)) continue;
        const b = btn(
          (s.title || s.id) +
            "　／　" +
            (states[s.turn_state] || s.turn_state) +
            (s.unsaved ? " ・ 未保存" : ""),
          async () => {
            dialog.close();
            await switchSession(s.id);
          },
        );
        b.classList.add("desk-task");
        b.append(hint("# " + (places[s.id] || "未分類") + "　" + time(s.updated_at)));
        body.append(b);
        total++;
      }
    if (!total) body.append(hint("該当する項目はありません。"));
  }
  function plan() {
    const body = modal("確認予定を登録");
    const title = el("input"),
      date = el("input"),
      repeat = choices(el("select"), { once: "一度", day: "毎日", week: "毎週" }, "once");
    date.type = "datetime-local";
    title.maxLength = 96;
    body.append(
      hint(
        "対象　" +
          (desktopSessionTitles.get(current) || current) +
          " ／ 通知はこのタブ内のみ。自動実行はしません。",
      ),
      field("予定名", title),
      field("端末の日時", date),
      field("繰り返し", repeat),
      btn(
        "登録",
        () => {
          if (!title.value.trim() || !Number.isFinite(Date.parse(date.value)))
            return status("予定名と日時を入力してください。");
          tasks.push({
            title: title.value.trim(),
            next: Date.parse(date.value),
            repeat: repeat.value,
            sid: current,
          });
          save("plans", tasks);
          taskList("plan");
          tick();
        },
        true,
      ),
    );
  }
  function tick() {
    const n = tasks.filter((t) => t.next <= Date.now()).length;
    const b = document.querySelector('[data-open="tasks"]');
    b.classList.toggle("due", n > 0);
    b.dataset.due = n ? "・" + n : "";
  }
  function payload() {
    const d = draft(current),
      text = box.value.trim(),
      attachments = pendingAttachments.map((p) => p.attachment);
    if (!current || host.composer_version !== 1 || host.session_id !== current)
      throw Error("送信先と対応サーバーを同期中です。");
    if (uploads.get(pendingAttachments)) throw Error("添付の処理が終わるまでお待ちください。");
    if (!text && !attachments.length) throw Error("送信する原稿が空です。");
    const rows = parts(text),
      only = rows.length && rows.every((v) => v.quote),
      hasQuote = rows.some((v) => v.quote);
    const mode = $("execModeSel").value;
    if (text.startsWith("/") && (routeResend(text) || mode === "chat"))
      throw Error("個別指定・引用・会話専用の原稿ではスラッシュコマンドは使えません。");
    return {
      action: "send",
      session_id: current,
      client_id: clientId,
      execution_mode: mode,
      attachments,
      text: text || "添付ファイルを解析して要点を報告してください。",
      step_cap: Math.min(host.step_limit, d.cap || host.step_limit),
      composer: {
        tool_names: only || mode === "chat" ? [] : d.tools,
        approval_mode: hasQuote || d.policy === "ask" ? "suggest" : d.policy || null,
        ask_every_tool: d.policy === "ask",
        reasoning_effort: d.effort || null,
        omit_pinned: d.omit,
        pinned_budget: d.pinned,
      },
    };
  }
  function routeResend(text) {
    const d = draft(current);
    return !!(
      d.tools ||
      d.effort ||
      d.policy ||
      d.omit ||
      d.pinned !== null ||
      d.cap ||
      parts(text).some((v) => v.quote)
    );
  }
  function transmit(request) {
    if (!ws || ws.readyState !== 1) throw Error("接続を確認してください。原稿は残っています。");
    if (request.session_id !== current || sessionBusy) throw Error("宛先が変更されました。");
    ws.send(JSON.stringify(request));
    const d = draft(current);
    d.previous = { body: box.value };
    box.value = "";
    pendingAttachments = [];
    d.files = pendingAttachments;
    d.tools = null;
    d.omit = false;
    d.pinned = null;
    d.cap = prefs.cap || null;
    d.effort = prefs.effort || "";
    d.policy = prefs.policy || "";
    $("draftEffort").value = d.effort;
    $("draftPolicy").value = d.policy;
    renderAttachBar();
    draw();
    editor(false);
    updateTurnState("queued");
    status("送信済み ・ 開始待ち");
  }
  function send() {
    if (dialog.open) return;
    if (isTurnActive(activeTurnState)) return status("途中指示か、次の依頼への予約を選べます。");
    try {
      const p = payload();
      // sendConfirm: "always" = always review, "never" = send directly,
      // anything else (including unset) keeps the previous conditional review.
      const needsReview =
        prefs.sendConfirm === "always" ||
        (prefs.sendConfirm !== "never" &&
          (expanded || prefs.enter === "ctrl" || p.attachments.length || routeResend(p.text)));
      if (needsReview) review();
      else transmit(p);
    } catch (e) {
      status(e.message);
    }
  }
  function review(way = "send") {
    let p;
    try {
      p = payload();
    } catch (e) {
      return status(e.message);
    }
    const turn = activeTurnId;
    if (way !== "send" && (!turn || !isTurnActive(activeTurnState)))
      return status("実行中のターンがありません。");
    const body = modal(
      way === "steer" ? "途中指示を確認" : way === "queue" ? "次の依頼を確認" : "送信プレビュー",
    );
    const opts = p.composer;
    body.append(
      hint("送信者　アズ　→　" + (desktopSessionTitles.get(current) || current) + "　" + current),
    );
    const view = el("div", null, "desk-read");
    attribution(view, p.text);
    body.append(view);
    if (way === "steer") {
      body.append(
        hint(
          "本文のみ。今の実行条件を維持し、次の推論ステップで反映します。実行中のツールの停止や承認は行いません。",
        ),
      );
      if (p.attachments.length || parts(p.text).some((x) => x.quote) || p.text.startsWith("/"))
        return status("途中指示は添付・引用・コマンドを含まないアズの本文だけです。");
    } else {
      const names = opts.tool_names;
      const policy = opts.ask_every_tool ? "毎回確認" : policyLabels[opts.approval_mode || ""];
      body.append(
        hint(
          "思考　" +
            effortLabels[opts.reasoning_effort || ""] +
            "　／　上限 " +
            p.step_cap +
            " step　／　" +
            p.execution_mode,
        ),
        hint(
          "承認　" +
            policy +
            "（ホスト上限 " +
            host.approval_mode +
            "）　固定記憶 " +
            (opts.omit_pinned ? "追加なし" : (opts.pinned_budget ?? host.pinned_limit) + " tok"),
        ),
        hint("ツール　" + (names === null ? "自動" : names.join(" ・ ") || "使用しない")),
      );
      if (parts(p.text).some((x) => x.quote))
        body.append(hint("引用は参考情報です。操作の承認には使いません。"));
      if (p.attachments.length)
        body.append(el("div", "添付　" + p.attachments.map((a) => a.filename).join("、")));
      if (way === "queue")
        body.append(
          hint(
            "このタブで現在のターンが正常完了した時に一度だけ送信します。原稿の変更・宛先切替・接続断・失敗・中断で取り消します。",
          ),
        );
    }
    const go = btn(
      way === "steer" ? "途中指示を送る" : way === "queue" ? "予約する" : "この内容で送信",
      async () => {
        if (JSON.stringify(p) !== JSON.stringify(payload()) || modalOwner !== current)
          return status("原稿か宛先が変わりました。もう一度確認してください。");
        if (way !== "send" && activeTurnId !== turn) return status("対象ターンが切り替わりました。");
        if (way === "send" && isTurnActive(activeTurnState))
          return status("実行中です。途中指示か次の依頼を選んでください。");
        go.disabled = true;
        if (way === "steer") {
          draft(current).lastSteer = "";
          try {
            const data = await apiFetch("/api/sessions/" + encodeURIComponent(current) + "/steer", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ turn_id: turn, text: p.text }),
            }).then((r) => r.json());
            if (!body.isConnected || current !== p.session_id) return;
            if (!data.ok) return status(data.error || "受付を確認できません。");
            dialog.close();
            if (box.value.trim() === p.text) {
              draft(current).previous = { body: box.value, files: [] };
              box.value = "";
              draw();
            }
            if (!draft(current).lastSteer?.includes("[" + turn + "]")) status("途中指示を受付 ・ 反映待ち");
          } finally {
            go.disabled = false;
          }
        } else if (way === "queue") {
          queued = { turn, p };
          dialog.close();
          $("queueBtn").textContent = "予約を解除";
          status("正常完了後に送信予定 ・ 宛先変更で解除");
        } else {
          dialog.close();
          transmit(p);
        }
      },
      true,
    );
    body.append(
      row(
        btn("編集に戻る", () => dialog.close()),
        go,
      ),
    );
  }
  function unqueue(msg) {
    queued = null;
    $("queueBtn").textContent = "次の依頼に予約";
    status(msg);
  }
  function observe(ev) {
    if (ev.type === "turn_started") status();
    if (ev.type === "info" && ev.message?.startsWith("途中指示")) {
      draft(current).lastSteer = ev.message;
      status(time(ev.timestamp) + "　" + ev.message);
    }
    if (!queued) return;
    if (
      ev.type === "turn_cancelled" ||
      ev.type === "turn_incomplete" ||
      ev.type === "error" ||
      (ev.type === "turn_state_changed" &&
        ["cancelled", "cancelling", "failed", "interrupted", "incomplete_response"].includes(ev.state))
    )
      return unqueue("予約を解除しました。原稿は残っています。");
    if (ev.type === "turn_completed" && queued.turn === ev.turn_id && ev.session_id === current) {
      const task = queued;
      unqueue("");
      try {
        if (JSON.stringify(task.p) !== JSON.stringify(payload()))
          return status("原稿または実行条件が変わったため予約を解除しました。");
        transmit(task.p);
      } catch (e) {
        status(e.message);
      }
    }
  }
  function disconnect() {
    if (queued) unqueue("切断したため予約を解除しました。");
  }
  function submitKey(e) {
    return (!expanded && prefs.enter !== "ctrl") || e.ctrlKey || e.metaKey;
  }
  const actions = {
    inbox,
    tasks: () => taskList(tasks.some((t) => t.next <= Date.now()) ? "plan" : "open"),
    settings,
    note,
    compose: () => editor(true),
    rag: () => showArea("rag"),
    memory: () => showArea("memory"),
  };
  for (const b of $("roomNav").querySelectorAll("button")) {
    b.onclick = () => {
      if (!current) return status("接続を待っています。");
      document.querySelector(".left-pane").classList.remove("open");
      actions[b.dataset.open]();
    };
  }
  const controls = {
    moveThread: move,
    notesBtn: note,
    mdBtn: markdown,
    quoteBtn: quote,
    templatesBtn: templates,
    draftOptions: options,
    toolPicker: tools,
    editorBtn: () => editor(!expanded),
    reviewBtn: () => review(),
    steerBtn: () => review("steer"),
    queueBtn: () => (queued ? unqueue("予約を解除しました。") : review("queue")),
  };
  for (const [k, f] of Object.entries(controls))
    $(k).onclick = () => {
      if (!current) return status("接続を待っています。");
      Promise.resolve()
        .then(f)
        .catch((e) => status(e.message));
    };
  $("draftEffort").onchange = (e) => {
    draft(current).effort = e.target.value;
  };
  $("draftPolicy").onchange = (e) => {
    draft(current).policy = e.target.value;
  };
  $("threadSearch").oninput = () => renderSessionList({ sessions: catalog, active: current });
  box.addEventListener("input", () => {
    if (queued) unqueue("原稿が変わったため予約を解除しました。");
    draw();
  });
  document.addEventListener("click", (event) => {
    const menu = document.querySelector(".host-menu");
    if (!menu.contains(event.target)) menu.open = false;
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") document.querySelector(".host-menu").open = false;
  });
  paintRooms();
  return {
    activate,
    threads,
    time,
    stamp,
    user,
    observe,
    draw,
    insert,
    citations,
    status,
    upload,
    send,
    hostState,
    place,
    channel,
    routeResend,
    submitKey,
    disconnect,
    forget,
  };
})();
bootDesktop().catch((e) => {
  if (!authRequired) Desk.status("接続エラー " + e.message);
});
