//! Persistent Memory Management (SQLite + FTS5 BM25), Session Store, and Workspace Rules Loader.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use nine_protocol::{ChatMessage, MemoryEntry, SessionSummary};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Unified SQLite-backed store for long-term agent memories and multi-session chat history.
#[derive(Clone)]
pub struct AgentStore {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl AgentStore {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let db_path = db_path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)
            .with_context(|| format!("Failed to open agent SQLite DB: {}", db_path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS memories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                scope TEXT NOT NULL DEFAULT 'global',
                category TEXT NOT NULL DEFAULT 'fact',
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                tags_json TEXT NOT NULL DEFAULT '[]',
                importance INTEGER NOT NULL DEFAULT 5,
                pinned INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                title, content, tags_text, category,
                content='memories', content_rowid='id'
            );

            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memories_fts(rowid, title, content, tags_text, category)
                VALUES (new.id, new.title, new.content, new.tags_json, new.category);
            END;

            CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, title, content, tags_text, category)
                VALUES ('delete', old.id, old.title, old.content, old.tags_json, old.category);
            END;

            CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, title, content, tags_text, category)
                VALUES ('delete', old.id, old.title, old.content, old.tags_json, old.category);
                INSERT INTO memories_fts(rowid, title, content, tags_text, category)
                VALUES (new.id, new.title, new.content, new.tags_json, new.category);
            END;

            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace TEXT NOT NULL,
                messages_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            ",
        )?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    // ---------- Memory Operations ----------

    #[allow(clippy::too_many_arguments)]
    pub fn memory_store(
        &self,
        scope: &str,
        category: &str,
        title: &str,
        content: &str,
        tags: &[String],
        importance: i32,
        pinned: bool,
    ) -> Result<MemoryEntry> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let tags_json = serde_json::to_string(tags)?;
        let imp = importance.clamp(1, 10);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO memories (scope, category, title, content, tags_json, importance, pinned, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![scope, category, title, content, tags_json, imp, pinned as i32, now_s, now_s],
        )?;
        let id = conn.last_insert_rowid();
        Ok(MemoryEntry {
            id,
            scope: scope.to_string(),
            category: category.to_string(),
            title: title.to_string(),
            content: content.to_string(),
            tags: tags.to_vec(),
            importance: imp,
            pinned,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn memory_search(
        &self,
        query: &str,
        scope: Option<&str>,
        category: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        let conn = self.conn.lock().unwrap();
        let limit = limit.clamp(1, 50) as i64;
        let trimmed = query.trim();

        // Sanitize FTS5 query tokens safely; fall back to LIKE if punctuation/CJK tokenization differs
        let mut results = Vec::new();
        if !trimmed.is_empty() {
            let fts_tokens: Vec<String> = trimmed
                .split_whitespace()
                .map(|t| {
                    let clean: String = t
                        .chars()
                        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                        .collect();
                    if clean.is_empty() {
                        String::new()
                    } else {
                        format!("\"{}\"*", clean)
                    }
                })
                .filter(|s| !s.is_empty())
                .collect();

            if !fts_tokens.is_empty() {
                let fts_q = fts_tokens.join(" OR ");
                let sql = "
                    SELECT m.id, m.scope, m.category, m.title, m.content, m.tags_json,
                           m.importance, m.pinned, m.created_at, m.updated_at
                    FROM memories_fts f
                    JOIN memories m ON m.id = f.rowid
                    WHERE memories_fts MATCH ?1
                      AND (?2 IS NULL OR m.scope = ?2 OR m.scope = 'global')
                      AND (?3 IS NULL OR m.category = ?3)
                    ORDER BY m.pinned DESC, (bm25(memories_fts) - m.importance * 0.25) ASC
                    LIMIT ?4";
                if let Ok(mut stmt) = conn.prepare(sql) {
                    if let Ok(rows) =
                        stmt.query_map(params![fts_q, scope, category, limit], row_to_memory)
                    {
                        for r in rows.flatten() {
                            results.push(r);
                        }
                    }
                }
            }
        }

        // Fallback LIKE scan (crucial for Japanese substrings where default FTS5 unicode61 splits on spaces)
        if results.is_empty() {
            let pat = format!("%{}%", trimmed);
            let sql = "
                SELECT id, scope, category, title, content, tags_json,
                       importance, pinned, created_at, updated_at
                FROM memories
                WHERE (?1 = '%%' OR title LIKE ?1 OR content LIKE ?1 OR tags_json LIKE ?1)
                  AND (?2 IS NULL OR scope = ?2 OR scope = 'global')
                  AND (?3 IS NULL OR category = ?3)
                ORDER BY pinned DESC, importance DESC, updated_at DESC
                LIMIT ?4";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![pat, scope, category, limit], row_to_memory)?;
            for r in rows {
                results.push(r?);
            }
        }
        Ok(results)
    }

    pub fn memory_list(&self, scope: Option<&str>, limit: usize) -> Result<Vec<MemoryEntry>> {
        let conn = self.conn.lock().unwrap();
        let limit = limit.clamp(1, 200) as i64;
        let sql = "
            SELECT id, scope, category, title, content, tags_json,
                   importance, pinned, created_at, updated_at
            FROM memories
            WHERE (?1 IS NULL OR scope = ?1 OR scope = 'global')
            ORDER BY pinned DESC, importance DESC, updated_at DESC
            LIMIT ?2";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![scope, limit], row_to_memory)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn memory_pinned(&self, scope: &str, limit: usize) -> Result<Vec<MemoryEntry>> {
        let conn = self.conn.lock().unwrap();
        let limit = limit.clamp(1, 50) as i64;
        let sql = "
            SELECT id, scope, category, title, content, tags_json,
                   importance, pinned, created_at, updated_at
            FROM memories
            WHERE pinned = 1 AND (scope = ?1 OR scope = 'global')
            ORDER BY importance DESC, updated_at DESC
            LIMIT ?2";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![scope, limit], row_to_memory)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn memory_set_pinned(&self, id: i64, pinned: bool) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE memories SET pinned = ?1, updated_at = ?2 WHERE id = ?3",
            params![pinned as i32, Utc::now().to_rfc3339(), id],
        )?;
        Ok(n > 0)
    }

    pub fn memory_delete(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    pub fn memory_count(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }

    // ---------- Session Operations ----------

    pub fn session_save(
        &self,
        id: &str,
        title: &str,
        workspace: &str,
        messages: &[ChatMessage],
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let msgs_json = serde_json::to_string(messages)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace, messages_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                messages_json = excluded.messages_json,
                updated_at = excluded.updated_at",
            params![id, title, workspace, msgs_json, now, now],
        )?;
        Ok(())
    }

    pub fn session_load(&self, id: &str) -> Result<Option<(SessionSummary, Vec<ChatMessage>)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace, messages_json, created_at, updated_at FROM sessions WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            let msgs_json: String = row.get(3)?;
            let msgs: Vec<ChatMessage> = serde_json::from_str(&msgs_json).unwrap_or_default();
            let sum = SessionSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                workspace: row.get(2)?,
                message_count: msgs.len(),
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            };
            Ok(Some((sum, msgs)))
        } else {
            Ok(None)
        }
    }

    pub fn session_list(&self, limit: usize) -> Result<Vec<SessionSummary>> {
        let conn = self.conn.lock().unwrap();
        let limit = limit.clamp(1, 100) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace, messages_json, created_at, updated_at
             FROM sessions ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            let msgs_json: String = row.get(3)?;
            let msgs: Vec<ChatMessage> = serde_json::from_str(&msgs_json).unwrap_or_default();
            Ok(SessionSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                workspace: row.get(2)?,
                message_count: msgs.len(),
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn session_delete(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }
}

fn row_to_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEntry> {
    let tags_json: String = row.get(5)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let created_s: String = row.get(8)?;
    let updated_s: String = row.get(9)?;
    let created_at = DateTime::parse_from_rfc3339(&created_s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let updated_at = DateTime::parse_from_rfc3339(&updated_s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    Ok(MemoryEntry {
        id: row.get(0)?,
        scope: row.get(1)?,
        category: row.get(2)?,
        title: row.get(3)?,
        content: row.get(4)?,
        tags,
        importance: row.get(6)?,
        pinned: row.get::<_, i32>(7)? != 0,
        created_at,
        updated_at,
    })
}

/// Discovers project-local instructions (`AGENTS.md`, `CLAUDE.md`, `.nine-agent/rules.md`, skills).
pub fn load_workspace_rules(workspace: &Path) -> String {
    let candidates = [
        workspace.join("AGENTS.md"),
        workspace.join("CLAUDE.md"),
        workspace.join(".nine-agent").join("rules.md"),
    ];
    let mut sections = Vec::new();
    for p in candidates {
        if let Ok(text) = std::fs::read_to_string(&p) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let clipped: String = trimmed.chars().take(6000).collect();
                sections.push(format!(
                    "### Workspace Rule ({})\n{}",
                    p.file_name().unwrap_or_default().to_string_lossy(),
                    clipped
                ));
            }
        }
    }
    // Load lightweight custom skill summaries from `.nine-agent/skills/*.md`
    let skills_dir = workspace.join(".nine-agent").join("skills");
    if let Ok(entries) = std::fs::read_dir(&skills_dir) {
        let mut skill_names = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) == Some("md") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    skill_names.push(format!("- `{}` ({})", stem, path.display()));
                }
            }
        }
        if !skill_names.is_empty() {
            sections.push(format!(
                "### Available Local Skills\n{}",
                skill_names.join("\n")
            ));
        }
    }
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_crud_and_japanese_search() {
        let dir = std::env::temp_dir().join(format!("nine_mem_test_{}", uuid::Uuid::new_v4()));
        let store = AgentStore::open(dir.join("agent.db")).unwrap();
        let e1 = store
            .memory_store(
                "proj",
                "decision",
                "NINE-Core Tensor Split 65:35",
                "RTX 4070 Ti SUPER と RTX 3060 では 65:35 の並列分割が最速",
                &["gpu".into(), "nine-core".into()],
                9,
                true,
            )
            .unwrap();
        assert!(e1.id > 0);
        let hits_en = store
            .memory_search("Tensor Split", Some("proj"), None, 10)
            .unwrap();
        assert_eq!(hits_en.len(), 1);
        let hits_ja = store
            .memory_search("並列分割", Some("proj"), None, 10)
            .unwrap();
        assert_eq!(hits_ja.len(), 1);
        let pinned = store.memory_pinned("proj", 10).unwrap();
        assert_eq!(pinned.len(), 1);
        assert!(store.memory_delete(e1.id).unwrap());
        assert_eq!(store.memory_count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_session_roundtrip() {
        let dir = std::env::temp_dir().join(format!("nine_sess_test_{}", uuid::Uuid::new_v4()));
        let store = AgentStore::open(dir.join("agent.db")).unwrap();
        let msgs = vec![
            ChatMessage::user("hello"),
            ChatMessage::assistant(Some("world".into()), None, None),
        ];
        store.session_save("s1", "Demo", "C:\\ws", &msgs).unwrap();
        let loaded = store.session_load("s1").unwrap().unwrap();
        assert_eq!(loaded.1.len(), 2);
        let list = store.session_list(10).unwrap();
        assert_eq!(list.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
