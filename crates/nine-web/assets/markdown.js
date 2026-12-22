/* NINE-Agent Offline GFM Markdown Renderer (Desktop & Smartphone Shared)
 * Zero external dependencies, XSS-safe, streaming-friendly (handles unclosed fences),
 * supports headings, GFM tables, fenced code blocks with copy button + diff coloring,
 * nested ordered/unordered/task lists, blockquotes, horizontal rules, links, bold/italic/strike/code.
 */
(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) {
    module.exports = api;
  }
  if (root) {
    root.NineMarkdown = api;
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";

  function escHtml(s) {
    return String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function sanitizeUrl(raw) {
    const trimmed = String(raw ?? "").trim();
    if (!trimmed) return null;
    // Strip ASCII control chars / whitespace tricks used in XSS payloads
    const compact = trimmed.replace(/[\u0000-\u001f\u007f\s]+/g, "");
    const lower = compact.toLowerCase();
    if (
      lower.startsWith("http://") ||
      lower.startsWith("https://") ||
      lower.startsWith("mailto:") ||
      lower.startsWith("/") ||
      lower.startsWith("#")
    ) {
      return trimmed;
    }
    return null;
  }

  function isImagePath(raw) {
    return /\.(?:png|jpe?g|webp|gif)(?:[?#].*)?$/i.test(String(raw || "").trim());
  }

  function mediaUrlForPath(raw) {
    const t = String(raw || "").trim();
    if (!t) return null;
    if (/^data:image\/(?:png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/=\s]+$/i.test(t)) {
      return t;
    }
    const lower = t.toLowerCase();
    if (lower.startsWith("http://") || lower.startsWith("https://") || lower.startsWith("/")) {
      return t;
    }
    if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^[a-z]:[\\/]/i.test(t)) {
      return null;
    }
    const norm = t.replace(/\\/g, "/");
    if (norm.split("/").some((seg) => seg === "..")) {
      return null;
    }
    if (!isImagePath(norm)) {
      return null;
    }
    return `/api/workspace-media?path=${encodeURIComponent(t)}`;
  }

  function sanitizeImageUrl(raw) {
    const trimmed = String(raw ?? "").trim();
    if (!trimmed) return null;
    const compact = trimmed.replace(/[\u0000-\u001f\u007f\s]+/g, "");
    const lower = compact.toLowerCase();
    if (/^data:image\/(?:png|jpeg|jpg|webp|gif);base64,[a-z0-9+/=]+$/i.test(compact)) {
      return trimmed;
    }
    if (lower.startsWith("http://") || lower.startsWith("https://") || lower.startsWith("/")) {
      return trimmed;
    }
    return mediaUrlForPath(trimmed);
  }

  function extractImageRefs(text, maxCount = 12) {
    const src = String(text || "");
    if (!src) return [];
    const seen = new Set();
    const out = [];
    const pushRef = (rawPath, labelRaw) => {
      if (out.length >= maxCount) return;
      const cleaned = String(rawPath || "").trim().replace(/[),.;:!?。、」』）\]】]+$/, "");
      if (!cleaned) return;
      const url = sanitizeImageUrl(cleaned);
      if (!url) return;
      if (seen.has(url)) return;
      seen.add(url);
      const label = labelRaw || cleaned.split(/[\\/]/).pop() || "image";
      out.push({ url, label, raw: cleaned });
    };

    // 1. Explicit Markdown images ![alt](url)
    for (const m of src.matchAll(/!\[([^\]]*)\]\(([^)\s]+)(?:\s+["'][^"']*["'])?\)/g)) {
      pushRef(m[2], m[1]);
    }
    // 2. Explicit API media/artifact URLs
    for (const m of src.matchAll(/\/api\/(?:artifacts\/[^\s"'`<>()]+|workspace-media\?[^\s"'`<>()]+)/gi)) {
      pushRef(m[0], null);
    }
    // 3. Inline code / quoted / whitespace-bounded paths ending in raster image extensions
    for (const m of src.matchAll(/`([^`\r\n]+?\.(?:png|jpe?g|webp|gif))`/gi)) {
      pushRef(m[1], null);
    }
    for (const m of src.matchAll(/(?:[A-Za-z]:\\(?:[^\s"'`<>|*?\r\n]+\\)*[^\s"'`<>|*?\r\n]+\.(?:png|jpe?g|webp|gif))/gi)) {
      pushRef(m[0], null);
    }
    for (const m of src.matchAll(/(?:^|[\s"'(\[「（])((?:artifacts|renders|screenshots|images|outputs?|captures?)[\\/][^\s"'`<>()\[\]「」『』（）]+\.(?:png|jpe?g|webp|gif))/gim)) {
      pushRef(m[1], null);
    }
    return out;
  }

  function renderDiffLines(code) {
    return String(code || "")
      .split("\n")
      .map((line) => {
        const e = escHtml(line);
        if (line.startsWith("+") && !line.startsWith("+++")) {
          return `<span class="diff-add">${e}</span>`;
        }
        if (line.startsWith("-") && !line.startsWith("---")) {
          return `<span class="diff-del">${e}</span>`;
        }
        if (line.startsWith("@@")) {
          return `<span class="diff-hunk">${e}</span>`;
        }
        return e;
      })
      .join("\n");
  }

  function renderCodeBlock(langRaw, code, streamingOpen) {
    const lang = String(langRaw || "")
      .trim()
      .split(/\s+/)[0]
      .replace(/[^A-Za-z0-9_+#.-]/g, "");
    const langLower = lang.toLowerCase();
    const label = lang || "code";
    const bodyHtml = langLower === "diff" ? renderDiffLines(code) : escHtml(code);
    const openTag = streamingOpen ? `<span class="md-code-stream">生成中...</span>` : "";
    return `<div class="md-code-block"><div class="md-code-hdr"><span class="md-code-lang">${escHtml(label)}</span><div class="md-code-tools">${openTag}<button class="md-copy-btn" type="button" onclick="NineMarkdown.copyCode(this)">📋 コピー</button></div></div><pre class="md-pre"><code class="language-${escHtml(langLower || "text")}">${bodyHtml}</code></pre></div>`;
  }

  function parseInline(raw) {
    const text = String(raw ?? "");
    if (!text) return "";

    const placeholders = [];
    const stash = (html) => {
      const idx = placeholders.length;
      placeholders.push(html);
      return `\u0000MDPH${idx}\u0000`;
    };

    // 1. Protect inline code spans first (supports multi-backtick delimiters like ``a ` b``)
    let work = "";
    let i = 0;
    while (i < text.length) {
      if (text[i] === "`") {
        let tickLen = 0;
        while (i + tickLen < text.length && text[i + tickLen] === "`") tickLen++;
        const delim = "`".repeat(tickLen);
        const closeIdx = text.indexOf(delim, i + tickLen);
        if (closeIdx !== -1) {
          let inner = text.slice(i + tickLen, closeIdx);
          // CommonMark: strip one single leading & trailing space if both present and not all spaces
          if (
            inner.length >= 2 &&
            inner.startsWith(" ") &&
            inner.endsWith(" ") &&
            inner.trim().length > 0
          ) {
            inner = inner.slice(1, -1);
          }
          work += stash(`<code class="md-inline-code">${escHtml(inner)}</code>`);
          i = closeIdx + tickLen;
          continue;
        }
        work += delim;
        i += tickLen;
      } else {
        work += text[i];
        i++;
      }
    }

    // 2. Escape remaining raw HTML (blocks all raw HTML/XSS injection)
    work = escHtml(work);

    // 3. Markdown images ![alt](url) and links [label](url) supporting balanced parens
    work = replaceImages(work, stash);
    work = replaceLinks(work, stash);

    // 4. Bare http/https autolinks (stashed so punctuation/underscores in URLs aren't italicized!)
    work = work.replace(
      /(^|[\s(「（【])((?:https?:\/\/)[^\s<>()「」『』（）【】]+)/g,
      (full, prefix, urlPart) => {
        let url = urlPart;
        let trail = "";
        while (/[.,;:!?。、」』）\]】]$/.test(url)) {
          trail = url.slice(-1) + trail;
          url = url.slice(0, -1);
        }
        const safe = sanitizeUrl(url.replace(/&amp;/g, "&"));
        if (!safe) return full;
        const a = `<a class="md-link" href="${escHtml(safe)}" target="_blank" rel="noopener noreferrer">${escHtml(safe)}</a>`;
        return `${prefix}${stash(a)}${trail}`;
      }
    );

    // 5. Bold + Italic, Bold, Strikethrough, Italic
    work = work.replace(/\*\*\*([^\s*](?:[\s\S]*?[^\s*])?)\*\*\*/g, "<strong><em>$1</em></strong>");
    work = work.replace(/\*\*([^\s*](?:[\s\S]*?[^\s*])?)\*\*/g, "<strong>$1</strong>");
    work = work.replace(
      /(^|[^\p{L}\p{N}_])__([^\s_](?:[\s\S]*?[^\s_])?)__(?=[^\p{L}\p{N}_]|$)/gu,
      "$1<strong>$2</strong>"
    );
    work = work.replace(/~~([^\s~](?:[\s\S]*?[^\s~])?)~~/g, "<del>$1</del>");
    work = work.replace(/(^|[^*])\*([^\s*](?:[^*\n]*?[^\s*])?)\*(?!\*)/g, "$1<em>$2</em>");
    work = work.replace(
      /(^|[^\p{L}\p{N}_])_([^\s_](?:[^_\n]*?[^\s_])?)_(?=[^\p{L}\p{N}_]|$)/gu,
      "$1<em>$2</em>"
    );

    // 6. Restore stashed inline code & links
    work = work.replace(/\u0000MDPH(\d+)\u0000/g, (_, idx) => placeholders[Number(idx)] || "");
    return work;
  }

  function replaceImages(escapedText, stash) {
    let out = "";
    let i = 0;
    while (i < escapedText.length) {
      if (escapedText[i] === "!" && escapedText[i + 1] === "[") {
        const closeBracket = escapedText.indexOf("]", i + 2);
        if (closeBracket !== -1 && escapedText[closeBracket + 1] === "(") {
          let depth = 1;
          let j = closeBracket + 2;
          while (j < escapedText.length && depth > 0) {
            if (escapedText[j] === "(") depth++;
            else if (escapedText[j] === ")") depth--;
            if (depth > 0) j++;
          }
          if (depth === 0) {
            const altRaw = escapedText.slice(i + 2, closeBracket);
            let rawSrc = escapedText.slice(closeBracket + 2, j).trim();
            const titleSplit = rawSrc.match(/^(\S+)\s+(?:&quot;.*&quot;|&#39;.*&#39;)$/);
            if (titleSplit) rawSrc = titleSplit[1];
            const decodedSrc = rawSrc.replace(/&amp;/g, "&");
            const safe = sanitizeImageUrl(decodedSrc);
            if (safe) {
              const altEsc = altRaw;
              const cap = altEsc ? `<figcaption class="md-img-cap">${altEsc}</figcaption>` : "";
              out += stash(
                `<figure class="md-img-wrap"><img class="md-img" src="${escHtml(safe)}" alt="${altEsc}" loading="lazy" onclick="window.NineMedia&&NineMedia.open(this.src,this.alt)" onerror="const f=this.closest('.md-img-wrap');if(f)f.classList.add('md-img-broken');" />${cap}</figure>`
              );
              i = j + 1;
              continue;
            }
          }
        }
      }
      out += escapedText[i];
      i++;
    }
    return out;
  }

  function replaceLinks(escapedText, stash) {
    let out = "";
    let i = 0;
    while (i < escapedText.length) {
      if (escapedText[i] === "[") {
        const closeBracket = escapedText.indexOf("]", i + 1);
        if (closeBracket !== -1 && escapedText[closeBracket + 1] === "(") {
          // Find matching ')' allowing balanced parentheses inside URL
          let depth = 1;
          let j = closeBracket + 2;
          while (j < escapedText.length && depth > 0) {
            if (escapedText[j] === "(") depth++;
            else if (escapedText[j] === ")") depth--;
            if (depth > 0) j++;
          }
          if (depth === 0) {
            const label = escapedText.slice(i + 1, closeBracket);
            let rawHref = escapedText.slice(closeBracket + 2, j).trim();
            // Strip optional link title: url "title"
            const titleSplit = rawHref.match(/^(\S+)\s+(?:&quot;.*&quot;|&#39;.*&#39;)$/);
            if (titleSplit) rawHref = titleSplit[1];
            const decodedHref = rawHref.replace(/&amp;/g, "&");
            const safe = sanitizeUrl(decodedHref);
            if (safe) {
              const external = /^https?:\/\//i.test(safe);
              const attrs = external ? ' target="_blank" rel="noopener noreferrer"' : "";
              const styledLabel = label
                .replace(/\*\*([^\s*](?:[\s\S]*?[^\s*])?)\*\*/g, "<strong>$1</strong>")
                .replace(/\*([^\s*](?:[^*\n]*?[^\s*])?)\*/g, "<em>$1</em>");
              out += stash(`<a class="md-link" href="${escHtml(safe)}"${attrs}>${styledLabel}</a>`);
              i = j + 1;
              continue;
            }
          }
        }
      }
      out += escapedText[i];
      i++;
    }
    return out;
  }

  function splitTableRow(line) {
    let s = line.trim();
    if (s.startsWith("|")) s = s.slice(1);
    if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
    const cells = [];
    let cur = "";
    let inCode = false;
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (ch === "\\" && i + 1 < s.length && s[i + 1] === "|") {
        cur += "|";
        i++;
        continue;
      }
      if (ch === "`") {
        inCode = !inCode;
        cur += ch;
        continue;
      }
      if (ch === "|" && !inCode) {
        cells.push(cur.trim());
        cur = "";
        continue;
      }
      cur += ch;
    }
    cells.push(cur.trim());
    return cells;
  }

  function parseTableAlignment(sepLine) {
    if (!sepLine || !sepLine.includes("-")) return null;
    const rawCells = splitTableRow(sepLine);
    if (rawCells.length === 0) return null;
    const aligns = [];
    for (const c of rawCells) {
      const t = c.trim();
      if (!/^:?-{3,}:?$/.test(t)) return null;
      if (t.startsWith(":") && t.endsWith(":")) aligns.push("center");
      else if (t.endsWith(":")) aligns.push("right");
      else aligns.push("left");
    }
    return aligns;
  }

  function isFenceOpen(line) {
    const m = line.match(/^\s{0,3}(`{3,}|~{3,})(.*)$/);
    if (!m) return null;
    const ch = m[1][0];
    // Per CommonMark, backtick fence info strings cannot contain backticks
    if (ch === "`" && m[2].includes("`")) return null;
    return { char: ch, len: m[1].length, lang: m[2].trim() };
  }

  function isFenceClose(line, fence) {
    const m = line.match(/^\s{0,3}(`{3,}|~{3,})\s*$/);
    return Boolean(m && m[1][0] === fence.char && m[1].length >= fence.len);
  }

  function isHorizontalRule(line) {
    return /^\s{0,3}(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$/.test(line);
  }

  function matchHeading(line) {
    const m = line.match(/^\s{0,3}(#{1,6})(?:\s+(.*?))?\s*#*\s*$/);
    if (!m) return null;
    if (!m[2] && line.trim().length > m[1].length) return null;
    return { level: m[1].length, text: (m[2] || "").trim() };
  }

  function matchListLine(line) {
    const m = line.match(/^(\s*)(?:([-*+])|(\d+)[.)])\s+(.*)$/);
    if (!m) return null;
    const indent = m[1].replace(/\t/g, "  ").length;
    const ordered = Boolean(m[3]);
    const start = ordered ? Number(m[3]) : 1;
    return { indent, ordered, start, text: m[4] };
  }

  function isBlockBoundary(lines, idx) {
    const line = lines[idx];
    if (!line || !line.trim()) return true;
    if (isFenceOpen(line)) return true;
    if (matchHeading(line)) return true;
    if (isHorizontalRule(line)) return true;
    if (/^\s{0,3}>/.test(line)) return true;
    if (matchListLine(line)) return true;
    if (
      idx + 1 < lines.length &&
      line.includes("|") &&
      parseTableAlignment(lines[idx + 1]) !== null
    ) {
      return true;
    }
    return false;
  }

  function renderListBlock(lines, startIdx) {
    const first = matchListLine(lines[startIdx]);
    const items = [];
    let i = startIdx;

    while (i < lines.length) {
      const line = lines[i];
      if (!line.trim()) {
        // Peek ahead: if next non-empty line is a list item at >= base indent, continue list
        let next = i + 1;
        while (next < lines.length && !lines[next].trim()) next++;
        const nextMatch = next < lines.length ? matchListLine(lines[next]) : null;
        if (nextMatch && nextMatch.indent >= first.indent && (nextMatch.indent > first.indent || nextMatch.ordered === first.ordered)) {
          i = next;
          continue;
        }
        break;
      }
      const lm = matchListLine(line);
      if (lm) {
        if (lm.indent < first.indent) break;
        if (lm.indent === first.indent && lm.ordered !== first.ordered) break;
        items.push({
          indent: lm.indent,
          ordered: lm.ordered,
          start: lm.start,
          lines: [lm.text],
        });
        i++;
        continue;
      }
      // Continuation line for previous item if indented or plain continuation
      if (items.length > 0 && !isFenceOpen(line) && !matchHeading(line) && !isHorizontalRule(line) && !/^\s{0,3}>/.test(line)) {
        items[items.length - 1].lines.push(line.trim());
        i++;
        continue;
      }
      break;
    }

    // Build nested HTML list tree from collected items
    const html = buildNestedListHtml(items, 0, first.indent);
    return { html: html.out, nextIdx: i };
  }

  function buildNestedListHtml(items, startPos, baseIndent) {
    const first = items[startPos];
    const tag = first.ordered ? "ol" : "ul";
    const startAttr = first.ordered && first.start !== 1 ? ` start="${first.start}"` : "";
    let out = `<${tag} class="md-list"${startAttr}>`;
    let idx = startPos;

    while (idx < items.length) {
      const it = items[idx];
      if (it.indent < baseIndent) break;
      if (it.indent === baseIndent && it.ordered !== first.ordered) break;
      if (it.indent > baseIndent) {
        // Guard against skipped nesting levels
        const nested = buildNestedListHtml(items, idx, it.indent);
        out += nested.out;
        idx = nested.nextPos;
        continue;
      }

      const rawText = it.lines.join("\n");
      const taskMatch = !first.ordered ? rawText.match(/^\[([ xX])\]\s+([\s\S]*)$/) : null;
      let liCls = "";
      let bodyHtml = "";
      if (taskMatch) {
        const checked = taskMatch[1].toLowerCase() === "x" ? " checked" : "";
        liCls = ' class="md-task"';
        bodyHtml = `<input type="checkbox" disabled${checked} /><span>${renderParagraphLines(taskMatch[2].split("\n"))}</span>`;
      } else {
        bodyHtml = renderParagraphLines(it.lines);
      }

      idx++;
      let childHtml = "";
      while (idx < items.length && items[idx].indent > baseIndent) {
        const nested = buildNestedListHtml(items, idx, items[idx].indent);
        childHtml += nested.out;
        idx = nested.nextPos;
      }

      out += `<li${liCls}>${bodyHtml}${childHtml}</li>`;
    }

    out += `</${tag}>`;
    return { out, nextPos: idx };
  }

  function renderParagraphLines(lines) {
    return lines.map((l) => parseInline(l)).join("<br />");
  }

  function renderBlocks(markdown) {
    const normalized = String(markdown ?? "").replace(/\r\n?/g, "\n");
    if (!normalized.trim()) return "";

    const lines = normalized.split("\n");
    const out = [];
    let i = 0;

    while (i < lines.length) {
      const line = lines[i];

      // Blank lines
      if (!line.trim()) {
        i++;
        continue;
      }

      // 1. Fenced code block (``` or ~~~)
      const fence = isFenceOpen(line);
      if (fence) {
        i++;
        const codeLines = [];
        let closed = false;
        while (i < lines.length) {
          if (isFenceClose(lines[i], fence)) {
            closed = true;
            i++;
            break;
          }
          codeLines.push(lines[i]);
          i++;
        }
        out.push(renderCodeBlock(fence.lang, codeLines.join("\n"), !closed));
        continue;
      }

      // 2. ATX Heading (#..######)
      const heading = matchHeading(line);
      if (heading) {
        const lvl = heading.level;
        out.push(`<h${lvl} class="md-h md-h${lvl}">${parseInline(heading.text)}</h${lvl}>`);
        i++;
        continue;
      }

      // 3. Horizontal rule
      if (isHorizontalRule(line)) {
        out.push('<hr class="md-hr" />');
        i++;
        continue;
      }

      // 4. Blockquote
      if (/^\s{0,3}>/.test(line)) {
        const qLines = [];
        while (i < lines.length && /^\s{0,3}>/.test(lines[i])) {
          qLines.push(lines[i].replace(/^\s{0,3}>\s?/, ""));
          i++;
        }
        out.push(`<blockquote class="md-quote">${renderBlocks(qLines.join("\n"))}</blockquote>`);
        continue;
      }

      // 5. GFM Table
      if (i + 1 < lines.length && line.includes("|")) {
        const aligns = parseTableAlignment(lines[i + 1]);
        if (aligns !== null) {
          const headers = splitTableRow(line);
          i += 2;
          const rows = [];
          while (i < lines.length && lines[i].trim() && lines[i].includes("|") && !isFenceOpen(lines[i])) {
            rows.push(splitTableRow(lines[i]));
            i++;
          }
          const colCount = Math.max(headers.length, aligns.length);
          let th = "";
          for (let c = 0; c < colCount; c++) {
            const al = aligns[c] || "left";
            th += `<th style="text-align:${al}">${parseInline(headers[c] || "")}</th>`;
          }
          const tb = rows
            .map((r) => {
              let tds = "";
              for (let c = 0; c < colCount; c++) {
                const al = aligns[c] || "left";
                tds += `<td style="text-align:${al}">${parseInline(r[c] || "")}</td>`;
              }
              return `<tr>${tds}</tr>`;
            })
            .join("");
          out.push(
            `<div class="md-table-wrap"><table class="md-table"><thead><tr>${th}</tr></thead><tbody>${tb}</tbody></table></div>`
          );
          continue;
        }
      }

      // 6. Ordered / Unordered / Task List
      if (matchListLine(line)) {
        const listRes = renderListBlock(lines, i);
        out.push(listRes.html);
        i = listRes.nextIdx;
        continue;
      }

      // 7. Paragraph
      const pLines = [line];
      i++;
      while (i < lines.length && !isBlockBoundary(lines, i)) {
        pLines.push(lines[i]);
        i++;
      }
      out.push(`<p class="md-p">${renderParagraphLines(pLines)}</p>`);
    }

    return out.join("");
  }

  function copyCode(btn) {
    if (!btn) return;
    const block = btn.closest(".md-code-block");
    const codeEl = block && block.querySelector("pre code");
    if (!codeEl) return;
    const text = codeEl.textContent || "";

    const markCopied = () => {
      const orig = btn.textContent;
      btn.textContent = "✔ コピー済";
      btn.classList.add("copied");
      setTimeout(() => {
        btn.textContent = orig;
        btn.classList.remove("copied");
      }, 1500);
    };

    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard
        .writeText(text)
        .then(markCopied)
        .catch(() => fallbackCopy(text, markCopied));
    } else {
      fallbackCopy(text, markCopied);
    }
  }

  function fallbackCopy(text, onSuccess) {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.top = "-9999px";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(ta);
      if (ok && onSuccess) onSuccess();
    } catch {}
  }

  return {
    render: renderBlocks,
    renderInline: parseInline,
    extractImageRefs,
    mediaUrlForPath,
    copyCode,
  };
});
