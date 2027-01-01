use chrono::Local;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteItem {
    pub text: String,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub topic_title: String,
    pub category: String,
    pub duration_seconds: f64,
    pub created_at: String,
    pub audio_file: String,
    pub status: String,
    pub error: String,
    pub quotes: Vec<QuoteItem>,
    pub transcribed_at: Option<String>,
    pub transcript_raw: String,
    pub transcript_edited: Option<String>,
    pub segments_json: String,
    pub transcribe_elapsed: Option<f64>,
    #[serde(default)]
    pub self_rating: i32,
}

impl SessionRecord {
    pub fn effective_transcript(&self) -> &str {
        self.transcript_edited
            .as_deref()
            .unwrap_or(self.transcript_raw.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftRecord {
    pub draft_id: String,
    pub filename: String,
    pub topic_title: String,
    pub category: String,
    pub duration_seconds: f64,
    pub size_bytes: i64,
    pub updated_at: String,
}

pub struct Database {
    conn: Mutex<Connection>,
    pub db_path: PathBuf,
}

impl Database {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir).map_err(|e| format!("无法创建数据目录: {e}"))?;
        let db_path = data_dir.join("voice_style_studio.db");
        let conn = Connection::open(&db_path).map_err(|e| format!("无法打开本地数据库: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;

             CREATE TABLE IF NOT EXISTS kv_store (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS sessions (
                 id TEXT PRIMARY KEY,
                 topic_title TEXT NOT NULL,
                 category TEXT NOT NULL,
                 duration_seconds REAL NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL,
                 audio_file TEXT NOT NULL,
                 status TEXT NOT NULL DEFAULT 'queued',
                 error TEXT NOT NULL DEFAULT '',
                 quotes_json TEXT NOT NULL DEFAULT '[]',
                 transcribed_at TEXT,
                 transcript_raw TEXT NOT NULL DEFAULT '',
                 transcript_edited TEXT,
                 segments_json TEXT NOT NULL DEFAULT '[]',
                 transcribe_elapsed REAL,
                 self_rating INTEGER NOT NULL DEFAULT 0
             );

             CREATE INDEX IF NOT EXISTS idx_sessions_created ON sessions(created_at DESC);

             CREATE TABLE IF NOT EXISTS drafts (
                 draft_id TEXT PRIMARY KEY,
                 filename TEXT NOT NULL,
                 topic_title TEXT NOT NULL,
                 category TEXT NOT NULL,
                 duration_seconds REAL NOT NULL DEFAULT 0,
                 size_bytes INTEGER NOT NULL DEFAULT 0,
                 updated_at TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS topic_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 title TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );",
        )
        .map_err(|e| format!("初始化数据库表结构失败: {e}"))?;

        // 兼容旧数据库：安全补齐 self_rating 列
        let _ = conn.execute(
            "ALTER TABLE sessions ADD COLUMN self_rating INTEGER NOT NULL DEFAULT 0",
            [],
        );

        let db = Self {
            conn: Mutex::new(conn),
            db_path,
        };
        db.migrate_legacy_json_files(data_dir);
        Ok(db)
    }

    /// 首次升级到 SQLite 时，自动将旧版 JSON 文件平滑迁移到数据库中，避免数据丢失。
    fn migrate_legacy_json_files(&self, data_dir: &Path) {
        if self.get_kv("migrated_legacy_v1").is_some() {
            return;
        }
        // 1. 迁移旧设置
        let old_settings = data_dir.join("desktop_settings.json");
        if old_settings.exists() && self.get_kv("settings").is_none() {
            if let Ok(raw) = fs::read_to_string(&old_settings) {
                let _ = self.set_kv("settings", &raw);
            }
        }
        // 2. 迁移旧 AI 深度风格提炼
        let old_ai = data_dir.join("ai_style_profile.md");
        if old_ai.exists() && self.get_kv("ai_style_profile").is_none() {
            if let Ok(raw) = fs::read_to_string(&old_ai) {
                let _ = self.set_kv("ai_style_profile", raw.trim());
            }
        }
        // 3. 迁移旧 sessions 目录
        let sessions_dir = data_dir.join("sessions");
        if let Ok(entries) = fs::read_dir(&sessions_dir) {
            for entry in entries.flatten() {
                let d = entry.path();
                if !d.is_dir() {
                    continue;
                }
                let Ok(meta_raw) = fs::read_to_string(d.join("meta.json")) else {
                    continue;
                };
                let Ok(mv) = serde_json::from_str::<Value>(&meta_raw) else {
                    continue;
                };
                let Some(id) = mv["id"].as_str() else {
                    continue;
                };
                if self.get_session(id).ok().flatten().is_some() {
                    continue;
                }
                let tr = fs::read_to_string(d.join("transcript.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_else(|| json!({}));

                let quotes: Vec<QuoteItem> = serde_json::from_value(mv["quotes"].clone()).unwrap_or_default();
                let rec = SessionRecord {
                    id: id.to_string(),
                    topic_title: mv["topic_title"].as_str().unwrap_or("自由表达").to_string(),
                    category: mv["category"].as_str().unwrap_or("表达").to_string(),
                    duration_seconds: mv["duration_seconds"].as_f64().unwrap_or(0.0),
                    created_at: mv["created_at"]
                        .as_str()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()),
                    audio_file: mv["audio_file"].as_str().unwrap_or("raw.webm").to_string(),
                    status: mv["status"].as_str().unwrap_or("done").to_string(),
                    error: mv["error"].as_str().unwrap_or("").to_string(),
                    quotes,
                    transcribed_at: mv["transcribed_at"].as_str().map(|s| s.to_string()),
                    transcript_raw: tr["text"].as_str().unwrap_or("").to_string(),
                    transcript_edited: tr["edited_text"].as_str().map(|s| s.to_string()),
                    segments_json: serde_json::to_string(&tr["segments"]).unwrap_or_else(|_| "[]".to_string()),
                    transcribe_elapsed: tr["elapsed_seconds"].as_f64(),
                    self_rating: 0,
                };
                let _ = self.insert_session(&rec);
            }
        }
        // 4. 迁移旧 drafts 目录
        let drafts_dir = data_dir.join("drafts");
        if let Ok(entries) = fs::read_dir(&drafts_dir) {
            for entry in entries.flatten() {
                let d = entry.path();
                if !d.is_dir() {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(d.join("draft.json")) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        if let (Some(did), Some(fname)) = (v["draft_id"].as_str(), v["filename"].as_str()) {
                            let size = fs::metadata(d.join(fname)).map(|m| m.len() as i64).unwrap_or(0);
                            let _ = self.upsert_draft(&DraftRecord {
                                draft_id: did.to_string(),
                                filename: fname.to_string(),
                                topic_title: v["topic_title"].as_str().unwrap_or("恢复的录音").to_string(),
                                category: v["category"].as_str().unwrap_or("表达").to_string(),
                                duration_seconds: v["duration_seconds"].as_f64().unwrap_or(0.0),
                                size_bytes: size,
                                updated_at: v["updated_at"]
                                    .as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()),
                            });
                        }
                    }
                }
            }
        }
        let _ = self.set_kv("migrated_legacy_v1", "1");
    }

    pub fn get_kv(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock();
        conn.query_row("SELECT value FROM kv_store WHERE key = ?1", params![key], |row| row.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_kv(&self, key: &str, value: &str) -> Result<(), String> {
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO kv_store (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now],
        )
        .map_err(|e| format!("写入数据库配置失败: {e}"))?;
        Ok(())
    }

    pub fn delete_kv(&self, key: &str) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM kv_store WHERE key = ?1", params![key])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn insert_session(&self, rec: &SessionRecord) -> Result<(), String> {
        let quotes_json = serde_json::to_string(&rec.quotes).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR REPLACE INTO sessions (
                id, topic_title, category, duration_seconds, created_at,
                audio_file, status, error, quotes_json, transcribed_at,
                transcript_raw, transcript_edited, segments_json, transcribe_elapsed, self_rating
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                rec.id,
                rec.topic_title,
                rec.category,
                rec.duration_seconds,
                rec.created_at,
                rec.audio_file,
                rec.status,
                rec.error,
                quotes_json,
                rec.transcribed_at,
                rec.transcript_raw,
                rec.transcript_edited,
                rec.segments_json,
                rec.transcribe_elapsed,
                rec.self_rating,
            ],
        )
        .map_err(|e| format!("写入录音记录失败: {e}"))?;
        Ok(())
    }

    pub fn update_session_status(&self, id: &str, status: &str, error: &str, duration: Option<f64>) -> Result<(), String> {
        let conn = self.conn.lock();
        if let Some(d) = duration {
            conn.execute(
                "UPDATE sessions SET status = ?2, error = ?3, duration_seconds = ?4 WHERE id = ?1",
                params![id, status, error, d],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE sessions SET status = ?2, error = ?3 WHERE id = ?1",
                params![id, status, error],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn save_transcription_result(
        &self,
        id: &str,
        raw_text: &str,
        segments_json: &str,
        elapsed: Option<f64>,
        transcribed_at: &str,
    ) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE sessions
             SET status = 'done', error = '', transcript_raw = ?2, segments_json = ?3,
                 transcribe_elapsed = ?4, transcribed_at = ?5
             WHERE id = ?1",
            params![id, raw_text, segments_json, elapsed, transcribed_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn update_session_user_fields(
        &self,
        id: &str,
        topic_title: Option<String>,
        quotes: Option<Vec<QuoteItem>>,
        edited_text: Option<String>,
        self_rating: Option<i32>,
    ) -> Result<(), String> {
        let conn = self.conn.lock();
        if let Some(t) = topic_title {
            if !t.trim().is_empty() {
                conn.execute(
                    "UPDATE sessions SET topic_title = ?2 WHERE id = ?1",
                    params![id, t.trim()],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        if let Some(q) = quotes {
            let qjson = serde_json::to_string(&q).unwrap_or_else(|_| "[]".to_string());
            conn.execute(
                "UPDATE sessions SET quotes_json = ?2 WHERE id = ?1",
                params![id, qjson],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(txt) = edited_text {
            conn.execute(
                "UPDATE sessions SET transcript_edited = ?2 WHERE id = ?1",
                params![id, txt],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(rating) = self_rating {
            let clamped = rating.clamp(0, 5);
            conn.execute(
                "UPDATE sessions SET self_rating = ?2 WHERE id = ?1",
                params![id, clamped],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn row_to_session(row: &rusqlite::Row) -> rusqlite::Result<SessionRecord> {
        let quotes_str: String = row.get(8)?;
        let quotes: Vec<QuoteItem> = serde_json::from_str(&quotes_str).unwrap_or_default();
        Ok(SessionRecord {
            id: row.get(0)?,
            topic_title: row.get(1)?,
            category: row.get(2)?,
            duration_seconds: row.get(3)?,
            created_at: row.get(4)?,
            audio_file: row.get(5)?,
            status: row.get(6)?,
            error: row.get(7)?,
            quotes,
            transcribed_at: row.get(9)?,
            transcript_raw: row.get(10)?,
            transcript_edited: row.get(11)?,
            segments_json: row.get(12)?,
            transcribe_elapsed: row.get(13)?,
            self_rating: row.get(14).unwrap_or(0),
        })
    }

    pub fn get_session(&self, id: &str) -> Result<Option<SessionRecord>, String> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, topic_title, category, duration_seconds, created_at,
                    audio_file, status, error, quotes_json, transcribed_at,
                    transcript_raw, transcript_edited, segments_json, transcribe_elapsed, self_rating
             FROM sessions WHERE id = ?1",
            params![id],
            Self::row_to_session,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, topic_title, category, duration_seconds, created_at,
                        audio_file, status, error, quotes_json, transcribed_at,
                        transcript_raw, transcript_edited, segments_json, transcribe_elapsed, self_rating
                 FROM sessions ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], Self::row_to_session)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows.flatten() {
            out.push(r);
        }
        Ok(out)
    }

    pub fn upsert_draft(&self, d: &DraftRecord) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO drafts (draft_id, filename, topic_title, category, duration_seconds, size_bytes, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(draft_id) DO UPDATE SET
               filename = excluded.filename,
               topic_title = excluded.topic_title,
               category = excluded.category,
               duration_seconds = excluded.duration_seconds,
               size_bytes = excluded.size_bytes,
               updated_at = excluded.updated_at",
            params![
                d.draft_id,
                d.filename,
                d.topic_title,
                d.category,
                d.duration_seconds,
                d.size_bytes,
                d.updated_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_drafts(&self) -> Vec<DraftRecord> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT draft_id, filename, topic_title, category, duration_seconds, size_bytes, updated_at
             FROM drafts ORDER BY updated_at DESC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |row| {
            Ok(DraftRecord {
                draft_id: row.get(0)?,
                filename: row.get(1)?,
                topic_title: row.get(2)?,
                category: row.get(3)?,
                duration_seconds: row.get(4)?,
                size_bytes: row.get(5)?,
                updated_at: row.get(6)?,
            })
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn get_draft(&self, draft_id: &str) -> Option<DraftRecord> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT draft_id, filename, topic_title, category, duration_seconds, size_bytes, updated_at
             FROM drafts WHERE draft_id = ?1",
            params![draft_id],
            |row| {
                Ok(DraftRecord {
                    draft_id: row.get(0)?,
                    filename: row.get(1)?,
                    topic_title: row.get(2)?,
                    category: row.get(3)?,
                    duration_seconds: row.get(4)?,
                    size_bytes: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn delete_draft(&self, draft_id: &str) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM drafts WHERE draft_id = ?1", params![draft_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_topic(&self, kind: &str, title: &str) {
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let conn = self.conn.lock();
        let _ = conn.execute(
            "INSERT INTO topic_history (kind, title, created_at) VALUES (?1, ?2, ?3)",
            params![kind, title, now],
        );
    }

    pub fn recent_topics(&self, limit: i64) -> Vec<String> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare("SELECT title FROM topic_history ORDER BY id DESC LIMIT ?1") else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit], |row| row.get::<_, String>(0)) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }
}
