//! 本地 SQLite 层：schema 对齐插件（prs/reviews/todos）+ sync_state 游标 + outbox 改动队列
//! + diff_cache。迁移用 PRAGMA user_version。

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};

pub const SCHEMA_VERSION: i32 = 14;
pub const REVIEW_SCORING_VERSION: &str = crate::reviewer::QUALITY_SCORING_VERSION;
const LEGACY_SCORING_VERSION: &str = "legacy";
const DEFAULT_SYNC_ENDPOINT: &str = "";
const DEFAULT_SYNC_GENERATION: i64 = 0;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS prs (
    repo TEXT NOT NULL, number INTEGER NOT NULL, title TEXT, author TEXT, url TEXT,
    head_sha TEXT, status TEXT NOT NULL DEFAULT 'pending', tags TEXT NOT NULL DEFAULT '[]',
    role TEXT NOT NULL DEFAULT 'reviewer', on_board INTEGER NOT NULL DEFAULT 0,
    priority INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
    ci_status TEXT, review_decision TEXT, turn TEXT, updated_at TEXT,
    source TEXT NOT NULL DEFAULT 'github',
    PRIMARY KEY (repo, number)
);
CREATE TABLE IF NOT EXISTS reviews (
    repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL, score REAL,
    dimensions TEXT, summary TEXT, flagged_files TEXT, reviewed_at TEXT,
    high_value INTEGER NOT NULL DEFAULT 0, oversized INTEGER NOT NULL DEFAULT 0,
    files_changed INTEGER, additions INTEGER, deletions INTEGER, size_label TEXT,
    pushed INTEGER NOT NULL DEFAULT 0, comments TEXT,
    status TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (repo, number, head_sha)
);
CREATE TABLE IF NOT EXISTS todos (
    id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL, repo TEXT, number INTEGER,
    done INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 0,
    created_at TEXT, done_at TEXT, updated_at TEXT
);
CREATE TABLE IF NOT EXISTS sync_state (key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL,
    created_at TEXT
);
CREATE TABLE IF NOT EXISTS diff_cache (
    repo TEXT NOT NULL, number INTEGER NOT NULL, diff TEXT NOT NULL, fetched_at TEXT,
    PRIMARY KEY (repo, number)
);
"#;

// v2：prs 增加 extras 缓存列（recent_commits / extras_detail / extras_updated_at），
// 与插件 schema 对齐，会话/Checks 标签页的数据来源。
const MIGRATE_V2: &str = r#"
ALTER TABLE prs ADD COLUMN recent_commits TEXT NOT NULL DEFAULT '[]';
ALTER TABLE prs ADD COLUMN extras_detail TEXT;
ALTER TABLE prs ADD COLUMN extras_updated_at TEXT;
"#;

// v3：deleted_prs 墓碑表（local 模式删除 PR 后防刷新/误加复活）。
// 表随库文件走：每个档案各自的 db 里独立一份，删除只影响本档案。
const MIGRATE_V3: &str = r#"
CREATE TABLE IF NOT EXISTS deleted_prs (
    repo TEXT NOT NULL, number INTEGER NOT NULL, deleted_at TEXT,
    PRIMARY KEY (repo, number)
);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertPrOutcome {
    Inserted,
    AlreadyExists,
    Tombstoned,
}

pub struct Db {
    pub conn: Connection,
}

/// UTC RFC3339（"YYYY-MM-DDTHH:MM:SSZ"）：与 GitHub meta 落库格式一致，
/// 字符串字典序即时间序（list_prs / 最新评审靠 ORDER BY 文本排序）。
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn normalize_timestamp(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return dt
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return dt
                .and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        }
    }
    s.to_string()
}

fn json_array_or_str(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Array(_) => serde_json::to_string(value).ok(),
        serde_json::Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn json_or_str(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
            serde_json::to_string(value).ok()
        }
        _ => None,
    }
}

fn parse_json_text(value: Option<&str>) -> serde_json::Value {
    value
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn review_status(r: &serde_json::Value) -> &str {
    if matches!(r["status"].as_str(), Some("complete" | "partial")) {
        return r["status"].as_str().unwrap_or("");
    }
    let summary = r["summary"].as_str().unwrap_or("");
    if summary == "[partial]" || summary.starts_with("[partial] ") {
        "partial"
    } else {
        ""
    }
}

fn normalized_review_score(
    r: &serde_json::Value,
    dimensions: Option<&str>,
) -> (Option<f64>, i64, String, String) {
    let dimensions = parse_json_text(dimensions);
    let status = review_status(r);
    let current_score = crate::reviewer::calculate_overall_score(&dimensions);
    let empty_diff = r["score"].is_null()
        && dimensions
            .as_object()
            .is_some_and(serde_json::Map::is_empty);
    let declared_version = r["scoring_version"].as_str().unwrap_or("").trim();
    let preserve_declared_version =
        !declared_version.is_empty() && declared_version != REVIEW_SCORING_VERSION;
    let (score, high_value, version) = if preserve_declared_version {
        (
            r["score"].as_f64(),
            r["high_value"].as_i64().unwrap_or(0),
            declared_version.to_string(),
        )
    } else if let Some(score) = current_score {
        (
            Some(score),
            i64::from(status != "partial" && crate::reviewer::is_high_quality(score)),
            REVIEW_SCORING_VERSION.to_string(),
        )
    } else if empty_diff {
        (None, 0, REVIEW_SCORING_VERSION.to_string())
    } else {
        (
            r["score"].as_f64(),
            r["high_value"].as_i64().unwrap_or(0),
            LEGACY_SCORING_VERSION.to_string(),
        )
    };
    let material = serde_json::json!({
        "repo": r["repo"].as_str().unwrap_or(""),
        "number": r["number"].as_i64().unwrap_or(0),
        "head_sha": r["head_sha"].as_str().unwrap_or(""),
        "scoring_version": version,
        "review_status": status,
        "dimensions": dimensions,
        "legacy_score": if version != REVIEW_SCORING_VERSION { r["score"].clone() } else { serde_json::Value::Null },
        "legacy_high_value": if version != REVIEW_SCORING_VERSION { r["high_value"].clone() } else { serde_json::Value::Null },
    });
    let input_hash = hex::encode(Sha256::digest(
        serde_json::to_vec(&material).unwrap_or_default(),
    ));
    (score, high_value, version, input_hash)
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        params![table],
        |row| row.get(0),
    )?)
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    anyhow::ensure!(
        matches!(
            table,
            "prs" | "reviews" | "todos" | "sync_state" | "outbox" | "diff_cache" | "deleted_prs"
        ),
        "unsupported table {table}"
    );
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    Ok(stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn add_column_if_missing(conn: &Connection, table: &str, column: &str, sql: &str) -> Result<()> {
    let columns = table_columns(conn, table)?;
    if !columns.is_empty() && !columns.iter().any(|c| c == column) {
        conn.execute_batch(sql)?;
    }
    Ok(())
}

fn reject_future_schema(conn: &Connection) -> Result<i32> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    anyhow::ensure!(
        version <= SCHEMA_VERSION,
        "数据库版本 {version} 高于当前支持的版本 {SCHEMA_VERSION}"
    );
    Ok(version)
}

pub fn validate_database(path: &std::path::Path) -> Result<()> {
    anyhow::ensure!(path.is_file(), "数据库文件不存在：{}", path.display());
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    reject_future_schema(&conn)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    anyhow::ensure!(
        integrity.eq_ignore_ascii_case("ok"),
        "SQLite 完整性检查失败：{integrity}"
    );
    let required: &[(&str, &[&str])] = &[
        (
            "prs",
            &[
                "repo",
                "number",
                "title",
                "author",
                "url",
                "head_sha",
                "status",
                "tags",
                "role",
                "on_board",
                "priority",
                "pinned",
                "ci_status",
                "review_decision",
                "turn",
                "updated_at",
            ],
        ),
        (
            "reviews",
            &[
                "repo",
                "number",
                "head_sha",
                "score",
                "dimensions",
                "summary",
                "flagged_files",
                "reviewed_at",
                "high_value",
                "oversized",
                "files_changed",
                "additions",
                "deletions",
                "size_label",
            ],
        ),
        (
            "todos",
            &[
                "id",
                "text",
                "repo",
                "number",
                "done",
                "priority",
                "created_at",
                "done_at",
                "updated_at",
            ],
        ),
        ("sync_state", &["key", "value"]),
        ("outbox", &["id", "kind", "payload", "created_at"]),
        ("diff_cache", &["repo", "number", "diff", "fetched_at"]),
    ];
    for (table, columns) in required {
        let actual = table_columns(&conn, table)?;
        anyhow::ensure!(
            !actual.is_empty(),
            "不是有效的 PR Desk 数据库：缺少 {table} 表"
        );
        for column in *columns {
            anyhow::ensure!(
                actual.iter().any(|c| c == column),
                "不是有效的 PR Desk 数据库：{table} 表缺少 {column} 列"
            );
        }
    }
    Ok(())
}

fn freeze_legacy_agent_reviews(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let ts = now();
    if table_exists(&tx, "agent_review_runs")? {
        tx.execute(
            "UPDATE agent_review_runs
             SET status='superseded', finished_at=COALESCE(finished_at, ?1),
                 error=COALESCE(NULLIF(error, ''), 'deep review retired')
             WHERE status IN ('queued','running','preparing','validating','waiting_decision')",
            params![&ts],
        )?;
    }
    if table_exists(&tx, "agent_decisions")? {
        tx.execute(
            "UPDATE agent_decisions
             SET status='superseded', resolved_at=COALESCE(resolved_at, ?1)
             WHERE status='open'",
            params![&ts],
        )?;
    }
    if table_exists(&tx, "agent_reviews")? {
        tx.execute(
            "UPDATE agent_reviews
             SET active_run_id=NULL, status='superseded',
                 error=COALESCE(NULLIF(error, ''), 'deep review retired'), updated_at=?1
             WHERE status IN ('queued','running','preparing','validating','waiting_decision')",
            params![&ts],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn migrate_timestamps(conn: &Connection) -> Result<()> {
    for (table, columns) in [
        (
            "prs",
            &["updated_at", "extras_updated_at", "importance_updated_at"][..],
        ),
        ("reviews", &["reviewed_at"][..]),
        ("todos", &["created_at", "done_at", "updated_at"][..]),
        ("outbox", &["created_at"][..]),
        ("deleted_prs", &["deleted_at"][..]),
        ("diff_cache", &["fetched_at"][..]),
    ] {
        let actual = table_columns(conn, table)?;
        for column in columns {
            if !actual.iter().any(|c| c == column) {
                continue;
            }
            let rows = {
                let mut stmt = conn.prepare(&format!(
                    "SELECT rowid, {column} FROM {table} WHERE {column} IS NOT NULL"
                ))?;
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (rowid, value) in rows {
                let normalized = normalize_timestamp(&value);
                if normalized != value {
                    conn.execute(
                        &format!("UPDATE {table} SET {column}=?1 WHERE rowid=?2"),
                        params![normalized, rowid],
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn migrate_review_scoring(conn: &Connection) -> Result<()> {
    if table_columns(conn, "reviews")?.is_empty() {
        return Ok(());
    }
    let rows = {
        let mut stmt = conn.prepare(
            "SELECT repo, number, head_sha, score, dimensions, high_value, scoring_version,
                summary, status FROM reviews",
        )?;
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<f64>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (repo, number, head_sha, score, dimensions, high_value, scoring_version, summary, status) in
        rows
    {
        let mut r = serde_json::json!({
            "repo": repo,
            "number": number,
            "head_sha": head_sha,
            "score": score,
            "high_value": high_value,
            "scoring_version": scoring_version,
            "summary": summary,
            "status": status,
        });
        if r["scoring_version"] == LEGACY_SCORING_VERSION {
            r["scoring_version"] = serde_json::Value::Null;
        }
        let (score, high_value, version, input_hash) =
            normalized_review_score(&r, dimensions.as_deref());
        conn.execute(
            "UPDATE reviews SET score=?1, high_value=?2, scoring_version=?3, input_hash=?4,
                status=?5 WHERE repo=?6 AND number=?7 AND head_sha=?8",
            params![
                score,
                high_value,
                version,
                input_hash,
                review_status(&r),
                repo,
                number,
                head_sha
            ],
        )?;
    }
    Ok(())
}

fn scoped_cursor_key(endpoint: &str, generation: i64) -> String {
    if endpoint == DEFAULT_SYNC_ENDPOINT && generation == DEFAULT_SYNC_GENERATION {
        "last_sync".to_string()
    } else {
        format!("last_sync@{}:{generation}:{endpoint}", endpoint.len())
    }
}

/// 用 SQLite 在线备份生成包含 WAL 内容的单文件快照，目标已存在时绝不覆盖。
pub fn backup_database(source: &std::path::Path, destination: &std::path::Path) -> Result<()> {
    anyhow::ensure!(source.is_file(), "数据库文件不存在：{}", source.display());
    anyhow::ensure!(
        !destination.exists(),
        "目标文件已存在：{}",
        destination.display()
    );
    if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let result = (|| -> Result<()> {
        let conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute("VACUUM INTO ?1", params![destination.to_string_lossy()])?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(destination);
    }
    result
}

impl Db {
    pub fn open(path: &std::path::Path) -> Result<Db> {
        let conn = Connection::open(path)?;
        reject_future_schema(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::migrate(conn)
    }

    pub fn open_memory() -> Result<Db> {
        let conn = Connection::open_in_memory()?;
        Self::migrate(conn)
    }

    fn migrate(conn: Connection) -> Result<Db> {
        let version = reject_future_schema(&conn)?;
        // 外部进程（插件等）持锁时写等 3s，避免直接 SQLITE_BUSY
        conn.pragma_update(None, "busy_timeout", 3000)?;
        if version < 1 {
            conn.execute_batch(SCHEMA_V1)?;
        }
        // reviews 增加 pushed 列（老库迁移；新库已含该列，忽略 duplicate column name）
        if let Err(e) = conn.execute(
            "ALTER TABLE reviews ADD COLUMN pushed INTEGER NOT NULL DEFAULT 0",
            [],
        ) {
            if !e.to_string().contains("duplicate column name") {
                return Err(e.into());
            }
        }
        // reviews 增加 comments 列（ocr 行级评论 JSON；老库迁移，同上幂等）
        if let Err(e) = conn.execute("ALTER TABLE reviews ADD COLUMN comments TEXT", []) {
            if !e.to_string().contains("duplicate column name") {
                return Err(e.into());
            }
        }
        // prs 增加 source 列：github=GitHub 火hose / server=sync_pull / inbox=手动预评审
        // （老库迁移；表不存在或列已存在则跳过，同 MIGRATE_V2 的列检查做法）
        let prs_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(prs)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !prs_cols.is_empty() && !prs_cols.iter().any(|c| c == "source") {
            conn.execute_batch("ALTER TABLE prs ADD COLUMN source TEXT NOT NULL DEFAULT 'github'")?;
        }
        // prs 增加 author_orgs 列（作者公开组织成员关系 JSON 数组；org 徽章数据源。
        // 本地模式由 refresh 从 /users/{author}/orgs 补齐；sync 行以服务端为准不覆盖）
        if !prs_cols.is_empty() && !prs_cols.iter().any(|c| c == "author_orgs") {
            conn.execute_batch(
                "ALTER TABLE prs ADD COLUMN author_orgs TEXT NOT NULL DEFAULT '[]'",
            )?;
        }
        // prs 增加 additions/deletions 列：Files 标签页拉到文件清单时把增删行数落库，
        // 列表 +/- 列用它兜底（评审记录的 r.additions 优先，见 list_prs 的 COALESCE）
        if !prs_cols.is_empty() && !prs_cols.iter().any(|c| c == "additions") {
            conn.execute_batch(
                "ALTER TABLE prs ADD COLUMN additions INTEGER;
                 ALTER TABLE prs ADD COLUMN deletions INTEGER;",
            )?;
        }
        // v8：PR 级重要性评分，与 reviews.score 的代码质量分独立。
        for (column, sql) in [
            (
                "importance_score",
                "ALTER TABLE prs ADD COLUMN importance_score REAL",
            ),
            (
                "importance_factors",
                "ALTER TABLE prs ADD COLUMN importance_factors TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "importance_version",
                "ALTER TABLE prs ADD COLUMN importance_version TEXT",
            ),
            (
                "importance_updated_at",
                "ALTER TABLE prs ADD COLUMN importance_updated_at TEXT",
            ),
            // v9：重要性校准方法与输入哈希。
            (
                "importance_method",
                "ALTER TABLE prs ADD COLUMN importance_method TEXT",
            ),
            (
                "importance_input_hash",
                "ALTER TABLE prs ADD COLUMN importance_input_hash TEXT",
            ),
        ] {
            if !prs_cols.is_empty() && !prs_cols.iter().any(|c| c == column) {
                conn.execute_batch(sql)?;
            }
        }
        // v8：GitHub 指派人 login 的 JSON 数组字符串；旧行默认无人指派。
        if !prs_cols.is_empty() && !prs_cols.iter().any(|c| c == "assignees") {
            conn.execute_batch("ALTER TABLE prs ADD COLUMN assignees TEXT NOT NULL DEFAULT '[]'")?;
        }
        if version < 2 {
            // v1 → v2：prs 加 extras 缓存列（幂等：列已存在则跳过）
            let cols: Vec<String> = {
                let mut stmt = conn.prepare("PRAGMA table_info(prs)")?;
                stmt.query_map([], |r| r.get::<_, String>(1))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            if !cols.iter().any(|c| c == "recent_commits") {
                conn.execute_batch(MIGRATE_V2)?;
            }
        }
        // v2 → v3：IF NOT EXISTS 天然幂等
        conn.execute_batch(MIGRATE_V3)?;

        // v10：缓存与评分都必须能追溯到 head/算法；同步状态按数据源代际隔离。
        add_column_if_missing(
            &conn,
            "diff_cache",
            "head_sha",
            "ALTER TABLE diff_cache ADD COLUMN head_sha TEXT",
        )?;
        add_column_if_missing(
            &conn,
            "reviews",
            "scoring_version",
            "ALTER TABLE reviews ADD COLUMN scoring_version TEXT NOT NULL DEFAULT 'legacy'",
        )?;
        add_column_if_missing(
            &conn,
            "reviews",
            "input_hash",
            "ALTER TABLE reviews ADD COLUMN input_hash TEXT",
        )?;
        add_column_if_missing(
            &conn,
            "prs",
            "ci_head_sha",
            "ALTER TABLE prs ADD COLUMN ci_head_sha TEXT",
        )?;
        for table in ["sync_state", "outbox", "reviews"] {
            add_column_if_missing(
                &conn,
                table,
                "endpoint",
                &format!("ALTER TABLE {table} ADD COLUMN endpoint TEXT NOT NULL DEFAULT ''"),
            )?;
            add_column_if_missing(
                &conn,
                table,
                "generation",
                &format!("ALTER TABLE {table} ADD COLUMN generation INTEGER NOT NULL DEFAULT 0"),
            )?;
        }
        add_column_if_missing(
            &conn,
            "reviews",
            "status",
            "ALTER TABLE reviews ADD COLUMN status TEXT NOT NULL DEFAULT ''",
        )?;
        if !table_columns(&conn, "reviews")?.is_empty() {
            conn.execute(
                "UPDATE reviews SET status='partial' WHERE status=''
                    AND (summary='[partial]' OR summary LIKE '[partial] %')",
                [],
            )?;
        }
        if !table_columns(&conn, "prs")?.is_empty() {
            conn.execute(
                "UPDATE prs SET ci_head_sha=head_sha
                 WHERE ci_status IS NOT NULL AND ci_head_sha IS NULL
                   AND head_sha IS NOT NULL AND head_sha<>''",
                [],
            )?;
            conn.execute_batch(
                "CREATE TRIGGER IF NOT EXISTS prs_ci_status_head
                 AFTER UPDATE OF ci_status ON prs
                 WHEN NEW.ci_status IS NOT OLD.ci_status
                    AND NEW.ci_head_sha IS OLD.ci_head_sha
                    AND NEW.head_sha IS OLD.head_sha
                 BEGIN
                    UPDATE prs SET ci_head_sha=NEW.head_sha WHERE rowid=NEW.rowid;
                 END",
            )?;
        }
        if !table_columns(&conn, "outbox")?.is_empty() {
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS outbox_sync_scope
                 ON outbox(endpoint, generation, id)",
            )?;
        }
        migrate_review_scoring(&conn)?;
        migrate_timestamps(&conn)?;
        freeze_legacy_agent_reviews(&conn)?;
        conn.execute_batch(crate::review::store::SCHEMA_V13)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Db { conn })
    }

    // ── 游标 ──
    pub fn get_cursor(&self) -> Result<Option<String>> {
        self.get_cursor_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION)
    }

    pub fn get_cursor_scoped(&self, endpoint: &str, generation: i64) -> Result<Option<String>> {
        let key = scoped_cursor_key(endpoint, generation);
        let mut stmt = self.conn.prepare(
            "SELECT value FROM sync_state WHERE key=?1 AND endpoint=?2 AND generation=?3",
        )?;
        let mut rows = stmt.query(params![key, endpoint, generation])?;
        Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
    }

    pub fn set_cursor(&self, ts: &str) -> Result<()> {
        self.set_cursor_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION, ts)
    }

    pub fn set_cursor_scoped(&self, endpoint: &str, generation: i64, ts: &str) -> Result<()> {
        let key = scoped_cursor_key(endpoint, generation);
        self.conn.execute(
            "INSERT INTO sync_state(key, value, endpoint, generation) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value,
                endpoint=excluded.endpoint, generation=excluded.generation",
            params![key, ts, endpoint, generation],
        )?;
        Ok(())
    }

    fn update_pending_scope(conn: &Connection, endpoint: &str) -> Result<()> {
        conn.execute(
            "UPDATE outbox SET generation=0 WHERE endpoint=?1",
            params![endpoint],
        )?;
        conn.execute(
            "UPDATE reviews SET generation=0 WHERE endpoint=?1 AND pushed=0",
            params![endpoint],
        )?;
        Ok(())
    }

    /// 设置页从旧 endpoint 切走前调用：此时旧连接是唯一有依据的 unscoped 属主。
    pub fn migrate_unscoped_pending(&self, endpoint: &str) -> Result<()> {
        if endpoint.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE outbox SET endpoint=?1, generation=0 WHERE endpoint=''",
            params![endpoint],
        )?;
        tx.execute(
            "UPDATE reviews SET endpoint=?1, generation=0 WHERE endpoint='' AND pushed=0",
            params![endpoint],
        )?;
        Self::update_pending_scope(&tx, endpoint)?;
        tx.commit()?;
        Ok(())
    }

    /// 首次同步兼容 v9/旧版 unscoped pending。只有库里没有其他 endpoint 的同步痕迹
    /// 才允许认领；有歧义时保留原样，绝不把 A 的改动推给 B。
    pub fn claim_unscoped_pending(&self, endpoint: &str) -> Result<()> {
        if endpoint.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        let other_endpoint: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sync_state WHERE endpoint<>'' AND endpoint<>?1
                UNION ALL SELECT 1 FROM outbox WHERE endpoint<>'' AND endpoint<>?1
                UNION ALL SELECT 1 FROM reviews WHERE endpoint<>'' AND endpoint<>?1
            )",
            params![endpoint],
            |row| row.get(0),
        )?;
        if !other_endpoint {
            tx.execute(
                "UPDATE outbox SET endpoint=?1, generation=0 WHERE endpoint=''",
                params![endpoint],
            )?;
            tx.execute(
                "UPDATE reviews SET endpoint=?1, generation=0 WHERE endpoint='' AND pushed=0",
                params![endpoint],
            )?;
        }
        Self::update_pending_scope(&tx, endpoint)?;
        tx.commit()?;
        Ok(())
    }

    // ── upsert（sync_pull 应用；幂等） ──
    pub fn upsert_pr(&self, p: &serde_json::Value) -> Result<()> {
        let assignees = json_array_or_str(&p["assignees"]);
        let author_orgs = json_array_or_str(&p["author_orgs"]);
        let ci_head_sha = p["ci_head_sha"].as_str().or_else(|| {
            (!p["ci_status"].is_null())
                .then(|| p["head_sha"].as_str())
                .flatten()
        });
        let updated_at = p["updated_at"].as_str().map(normalize_timestamp);
        let extras_updated_at = p["extras_updated_at"].as_str().map(normalize_timestamp);
        self.conn.execute(
            "INSERT INTO prs(repo, number, title, author, url, head_sha, status, tags, role,
                on_board, priority, pinned, ci_status, review_decision, turn, updated_at,
                recent_commits, extras_detail, extras_updated_at, source, assignees,
                author_orgs, ci_head_sha)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                COALESCE(?21, '[]'), COALESCE(?22, '[]'), ?23)
             ON CONFLICT(repo, number) DO UPDATE SET
                title=excluded.title, author=excluded.author, url=excluded.url,
                head_sha=excluded.head_sha, status=excluded.status, tags=excluded.tags,
                role=excluded.role, on_board=excluded.on_board, priority=excluded.priority,
                pinned=excluded.pinned, ci_status=excluded.ci_status,
                review_decision=excluded.review_decision, turn=excluded.turn,
                updated_at=excluded.updated_at,
                recent_commits=excluded.recent_commits,
                extras_detail=excluded.extras_detail,
                extras_updated_at=excluded.extras_updated_at,
                source=CASE
                    WHEN excluded.source='server' OR prs.source='server' THEN 'server'
                    WHEN excluded.source='inbox' OR prs.source='inbox' THEN 'inbox'
                    ELSE 'github' END,
                assignees=COALESCE(?21, prs.assignees),
                author_orgs=COALESCE(?22, prs.author_orgs),
                ci_head_sha=COALESCE(?23, prs.ci_head_sha)",
            params![
                p["repo"].as_str().unwrap_or(""),
                p["number"].as_i64().unwrap_or(0),
                p["title"].as_str(),
                p["author"].as_str(),
                p["url"].as_str(),
                p["head_sha"].as_str(),
                p["status"].as_str().unwrap_or("pending"),
                p["tags"].as_str().unwrap_or("[]"),
                p["role"].as_str().unwrap_or("reviewer"),
                p["on_board"].as_i64().unwrap_or(0),
                p["priority"].as_i64().unwrap_or(0),
                p["pinned"].as_i64().unwrap_or(0),
                p["ci_status"].as_str(),
                p["review_decision"].as_str(),
                p["turn"].as_str(),
                updated_at,
                p["recent_commits"].as_str().unwrap_or("[]"),
                p["extras_detail"].as_str(),
                extras_updated_at,
                p["source"].as_str().unwrap_or("github"),
                assignees,
                author_orgs,
                ci_head_sha,
            ],
        )?;
        Ok(())
    }

    /// 兼容入口：本地评审。新代码应明确调用 upsert_local_review / upsert_remote_review。
    pub fn upsert_review(&self, r: &serde_json::Value) -> Result<()> {
        self.upsert_local_review(r)
    }

    pub fn upsert_local_review(&self, r: &serde_json::Value) -> Result<()> {
        self.upsert_local_review_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION, r)
    }

    pub fn upsert_local_review_scoped(
        &self,
        endpoint: &str,
        generation: i64,
        r: &serde_json::Value,
    ) -> Result<()> {
        self.write_review(r, 0, endpoint, generation)
    }

    pub fn upsert_remote_review(&self, r: &serde_json::Value) -> Result<()> {
        self.write_review(r, 1, DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION)
    }

    fn write_review(
        &self,
        r: &serde_json::Value,
        pushed: i64,
        endpoint: &str,
        generation: i64,
    ) -> Result<()> {
        let comments: Option<String> = match &r["comments"] {
            serde_json::Value::Array(_) => Some(serde_json::to_string(&r["comments"])?),
            serde_json::Value::String(s) => Some(s.clone()),
            _ => None,
        };
        let dimensions = json_or_str(&r["dimensions"]);
        let flagged_files = json_or_str(&r["flagged_files"]);
        let (score, high_value, scoring_version, input_hash) =
            normalized_review_score(r, dimensions.as_deref());
        let status = review_status(r);
        let reviewed_at = r["reviewed_at"].as_str().map(normalize_timestamp);
        self.conn.execute(
            "INSERT INTO reviews(repo, number, head_sha, score, dimensions, summary,
                flagged_files, reviewed_at, high_value, oversized, files_changed,
                additions, deletions, size_label, pushed, comments, scoring_version, input_hash,
                endpoint, generation, status)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
             ON CONFLICT(repo, number, head_sha) DO UPDATE SET
                score=excluded.score, dimensions=excluded.dimensions,
                summary=excluded.summary, flagged_files=excluded.flagged_files,
                reviewed_at=excluded.reviewed_at, high_value=excluded.high_value,
                oversized=excluded.oversized, files_changed=excluded.files_changed,
                additions=excluded.additions, deletions=excluded.deletions,
                size_label=excluded.size_label, pushed=excluded.pushed,
                comments=COALESCE(excluded.comments, reviews.comments),
                scoring_version=excluded.scoring_version, input_hash=excluded.input_hash,
                endpoint=excluded.endpoint, generation=excluded.generation, status=excluded.status
             WHERE ?15=0 OR reviews.pushed=1",
            params![
                r["repo"].as_str().unwrap_or(""),
                r["number"].as_i64().unwrap_or(0),
                r["head_sha"].as_str().unwrap_or(""),
                score,
                dimensions,
                r["summary"].as_str(),
                flagged_files,
                reviewed_at,
                high_value,
                r["oversized"].as_i64().unwrap_or(0),
                r["files_changed"].as_i64(),
                r["additions"].as_i64(),
                r["deletions"].as_i64(),
                r["size_label"].as_str(),
                pushed,
                comments,
                scoring_version,
                input_hash,
                endpoint,
                generation,
                status,
            ],
        )?;
        Ok(())
    }

    /// 待推送的本地评审（pushed=0）；dimensions/flagged_files 从 JSON 字符串解析回对象/数组。
    pub fn unpushed_reviews(&self) -> Result<Vec<serde_json::Value>> {
        self.unpushed_reviews_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION)
    }

    pub fn unpushed_reviews_scoped(
        &self,
        endpoint: &str,
        generation: i64,
    ) -> Result<Vec<serde_json::Value>> {
        self.unpushed_reviews_query(endpoint, Some(generation))
    }

    pub fn unpushed_reviews_for_sync(&self, endpoint: &str) -> Result<Vec<serde_json::Value>> {
        self.claim_unscoped_pending(endpoint)?;
        self.unpushed_reviews_query(endpoint, None)
    }

    fn unpushed_reviews_query(
        &self,
        endpoint: &str,
        generation: Option<i64>,
    ) -> Result<Vec<serde_json::Value>> {
        let scope = generation
            .map(|generation| format!(" AND generation={generation}"))
            .unwrap_or_default();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT repo, number, head_sha, score, dimensions, summary, flagged_files,
                reviewed_at, high_value, oversized, files_changed, additions, deletions, size_label,
                comments, scoring_version, input_hash, status
             FROM reviews WHERE pushed=0 AND endpoint=?1{scope} ORDER BY reviewed_at, rowid",
        ))?;
        let rows = stmt
            .query_map(params![endpoint], |r| {
                let dims: Option<serde_json::Value> = r
                    .get::<_, Option<String>>(4)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                let flagged: Option<serde_json::Value> = r
                    .get::<_, Option<String>>(6)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                let comments: Option<serde_json::Value> = r
                    .get::<_, Option<String>>(14)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                Ok(serde_json::json!({
                    "repo": r.get::<_, String>(0)?,
                    "number": r.get::<_, i64>(1)?,
                    "head_sha": r.get::<_, String>(2)?,
                    "score": r.get::<_, Option<f64>>(3)?,
                    "dimensions": dims,
                    "summary": r.get::<_, Option<String>>(5)?,
                    "flagged_files": flagged,
                    "reviewed_at": r.get::<_, Option<String>>(7)?,
                    "high_value": r.get::<_, i64>(8)?,
                    "oversized": r.get::<_, i64>(9)?,
                    "files_changed": r.get::<_, Option<i64>>(10)?,
                    "additions": r.get::<_, Option<i64>>(11)?,
                    "deletions": r.get::<_, Option<i64>>(12)?,
                    "size_label": r.get::<_, Option<String>>(13)?,
                    "comments": comments,
                    "scoring_version": r.get::<_, String>(15)?,
                    "input_hash": r.get::<_, Option<String>>(16)?,
                    "status": r.get::<_, String>(17)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 推送成功后按 (repo, number, head_sha) 置 pushed=1。
    pub fn mark_reviews_pushed(&self, keys: &[(String, i64, String)]) -> Result<()> {
        for (repo, number, head_sha) in keys {
            self.conn.execute(
                "UPDATE reviews SET pushed=1 WHERE repo=?1 AND number=?2 AND head_sha=?3",
                params![repo, number, head_sha],
            )?;
        }
        Ok(())
    }

    pub fn mark_reviews_pushed_scoped(
        &self,
        endpoint: &str,
        generation: i64,
        keys: &[(String, i64, String, String, String, Option<String>)],
    ) -> Result<()> {
        for (repo, number, head_sha, input_hash, reviewed_at, summary) in keys {
            self.conn.execute(
                "UPDATE reviews SET pushed=1
                 WHERE repo=?1 AND number=?2 AND head_sha=?3 AND input_hash=?4
                   AND reviewed_at IS ?5 AND summary IS ?6
                   AND endpoint=?7 AND generation=?8 AND pushed=0",
                params![
                    repo,
                    number,
                    head_sha,
                    input_hash,
                    reviewed_at,
                    summary,
                    endpoint,
                    generation
                ],
            )?;
        }
        Ok(())
    }

    pub fn mark_reviews_pushed_for_sync(
        &self,
        endpoint: &str,
        keys: &[(String, i64, String, String, String, Option<String>)],
    ) -> Result<()> {
        for (repo, number, head_sha, input_hash, reviewed_at, summary) in keys {
            self.conn.execute(
                "UPDATE reviews SET pushed=1, generation=0
                 WHERE repo=?1 AND number=?2 AND head_sha=?3 AND input_hash=?4
                   AND reviewed_at IS ?5 AND summary IS ?6
                   AND endpoint=?7 AND pushed=0",
                params![
                    repo,
                    number,
                    head_sha,
                    input_hash,
                    reviewed_at,
                    summary,
                    endpoint
                ],
            )?;
        }
        Ok(())
    }

    pub fn upsert_todo(&self, t: &serde_json::Value) -> Result<()> {
        let id = t["id"].as_i64().unwrap_or(0);
        self.conn.execute(
            "INSERT INTO todos(id, text, repo, number, done, priority, created_at, done_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET text=excluded.text, repo=excluded.repo,
                number=excluded.number, done=excluded.done, priority=excluded.priority,
                done_at=excluded.done_at, updated_at=excluded.updated_at",
            params![
                id,
                t["text"].as_str().unwrap_or(""),
                t["repo"].as_str(),
                t["number"].as_i64(),
                t["done"].as_i64().unwrap_or(0),
                t["priority"].as_i64().unwrap_or(0),
                t["created_at"].as_str().map(normalize_timestamp),
                t["done_at"].as_str().map(normalize_timestamp),
                t["updated_at"].as_str().map(normalize_timestamp),
            ],
        )?;
        Ok(())
    }

    // ── 列表查询 ──
    /// 列表行：prs + 当前 head 最近 review 的 score/体量。
    /// `sources` 非空时只返回这些来源的行（sync 模式传 ["server","inbox"]，本地模式传 &[]）。
    /// 显式列名（不用 p.*）：source 列在新库（CREATE 内）与老库（ALTER 追加）位置不同。
    pub fn list_prs(&self, sources: &[&str]) -> Result<Vec<serde_json::Value>> {
        let where_clause = if sources.is_empty() {
            String::new()
        } else {
            let ph = (1..=sources.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            format!("WHERE p.source IN ({ph})")
        };
        let sql = format!(
            "SELECT p.repo, p.number, p.title, p.author, p.url, p.status, p.tags, p.role,
                p.on_board, p.priority, p.pinned,
                CASE WHEN p.ci_head_sha IS NOT NULL AND p.ci_head_sha<>''
                          AND p.ci_head_sha=p.head_sha
                     THEN p.ci_status ELSE NULL END,
                p.review_decision, p.turn,
                p.updated_at, p.recent_commits, p.extras_detail, p.source, p.author_orgs,
                r.score, r.reviewed_at, r.size_label, r.additions, r.deletions,
                p.additions, p.deletions, p.importance_score, p.importance_factors,
                p.importance_version, p.importance_updated_at,
                p.importance_method, p.importance_input_hash, p.assignees, p.ci_head_sha,
                p.head_sha, r.head_sha, r.scoring_version
             FROM prs p
             LEFT JOIN reviews r ON r.rowid = (
                SELECT r2.rowid FROM reviews r2
                WHERE r2.repo=p.repo AND r2.number=p.number AND r2.head_sha=p.head_sha
                ORDER BY r2.reviewed_at DESC LIMIT 1)
             {where_clause}
             ORDER BY p.pinned DESC, p.updated_at DESC, p.repo, p.number"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(sources.iter()), |row| {
                let importance_factors =
                    serde_json::from_str::<serde_json::Value>(&row.get::<_, String>(27)?)
                        .ok()
                        .filter(|v| v.is_array())
                        .unwrap_or_else(|| serde_json::json!([]));
                let current_review = row.get::<_, Option<String>>(35)?
                    == row.get::<_, Option<String>>(34)?
                    && row.get::<_, Option<String>>(36)?.as_deref() == Some(REVIEW_SCORING_VERSION);
                let score = if current_review {
                    row.get::<_, Option<f64>>(19)?
                } else {
                    None
                };
                let size_label = if current_review {
                    row.get::<_, Option<String>>(21)?
                } else {
                    None
                };
                let review_additions = current_review
                    .then(|| row.get::<_, Option<i64>>(22))
                    .transpose()?
                    .flatten();
                let review_deletions = current_review
                    .then(|| row.get::<_, Option<i64>>(23))
                    .transpose()?
                    .flatten();
                Ok(serde_json::json!({
                    "repo": row.get::<_, String>(0)?,
                    "number": row.get::<_, i64>(1)?,
                    "title": row.get::<_, Option<String>>(2)?,
                    "author": row.get::<_, Option<String>>(3)?,
                    "url": row.get::<_, Option<String>>(4)?,
                    "status": row.get::<_, String>(5)?,
                    "tags": row.get::<_, String>(6)?,
                    "role": row.get::<_, String>(7)?,
                    "on_board": row.get::<_, i64>(8)?,
                    "priority": row.get::<_, i64>(9)?,
                    "pinned": row.get::<_, i64>(10)?,
                    "ci_status": row.get::<_, Option<String>>(11)?,
                    "review_decision": row.get::<_, Option<String>>(12)?,
                    "turn": row.get::<_, Option<String>>(13)?,
                    "updated_at": row.get::<_, Option<String>>(14)?,
                    "recent_commits": row.get::<_, Option<String>>(15)?,
                    "extras_detail": row.get::<_, Option<String>>(16)?,
                    "source": row.get::<_, String>(17)?,
                    "author_orgs": row.get::<_, String>(18)?,
                    "score": score,
                    "size_label": size_label,
                    // +/- 列：当前算法、当前 head 的评审优先，否则用 PR 级增删
                    "additions": review_additions.or(row.get::<_, Option<i64>>(24)?),
                    "deletions": review_deletions.or(row.get::<_, Option<i64>>(25)?),
                    "importance_score": row.get::<_, Option<f64>>(26)?,
                    "importance_factors": importance_factors,
                    "importance_version": row.get::<_, Option<String>>(28)?,
                    "importance_updated_at": row.get::<_, Option<String>>(29)?,
                    "importance_method": row.get::<_, Option<String>>(30)?,
                    "importance_input_hash": row.get::<_, Option<String>>(31)?,
                    "assignees": row.get::<_, String>(32)?,
                    "ci_head_sha": row.get::<_, Option<String>>(33)?,
                    "head_sha": row.get::<_, Option<String>>(34)?,
                    "review_head_sha": row.get::<_, Option<String>>(35)?,
                    "scoring_version": row.get::<_, Option<String>>(36)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_review(&self, repo: &str, number: i64) -> Result<Option<serde_json::Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT score, dimensions, summary, flagged_files, reviewed_at, size_label,
                    files_changed, additions, deletions, comments, scoring_version, input_hash, head_sha,
                    status
             FROM reviews WHERE repo=?1 AND number=?2
             ORDER BY reviewed_at DESC, head_sha DESC LIMIT 1",
        )?;
        let mut rows = stmt.query(params![repo, number])?;
        if let Some(r) = rows.next()? {
            // comments：TEXT 解析回 JSON 数组，失败/缺失给 null
            let comments: serde_json::Value = r
                .get::<_, Option<String>>(9)?
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .filter(|v| v.is_array())
                .unwrap_or(serde_json::Value::Null);
            return Ok(Some(serde_json::json!({
                "score": r.get::<_, Option<f64>>(0)?,
                "dimensions": r.get::<_, Option<String>>(1)?,
                "summary": r.get::<_, Option<String>>(2)?,
                "flagged_files": r.get::<_, Option<String>>(3)?,
                "reviewed_at": r.get::<_, Option<String>>(4)?,
                "size_label": r.get::<_, Option<String>>(5)?,
                "files_changed": r.get::<_, Option<i64>>(6)?,
                "additions": r.get::<_, Option<i64>>(7)?,
                "deletions": r.get::<_, Option<i64>>(8)?,
                "comments": comments,
                "comments_raw": r.get::<_, Option<String>>(9)?,
                "scoring_version": r.get::<_, String>(10)?,
                "input_hash": r.get::<_, Option<String>>(11)?,
                "head_sha": r.get::<_, String>(12)?,
                "status": r.get::<_, String>(13)?,
            })));
        }
        Ok(None)
    }

    pub fn pr_head_sha(&self, repo: &str, number: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT head_sha FROM prs WHERE repo=?1 AND number=?2",
                params![repo, number],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// PR 是否已在本地库（Inbox「+ 预评审」的去重判断：避免 upsert 把已有行字段覆盖成空）。
    pub fn pr_exists(&self, repo: &str, number: i64) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM prs WHERE repo=?1 AND number=?2",
            params![repo, number],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 批量存在性检查（替代 Inbox 的 N+1 逐行 pr_exists）：返回已存在的 (repo, number) 集合。
    /// 每批 400 键（800 个绑定参数，低于 SQLite 默认 999 上限）。
    pub fn existing_pr_keys(
        &self,
        keys: &[(String, i64)],
    ) -> rusqlite::Result<std::collections::HashSet<(String, i64)>> {
        let mut out = std::collections::HashSet::new();
        for chunk in keys.chunks(400) {
            let ph = chunk
                .iter()
                .enumerate()
                .map(|(i, _)| format!("(?{},?{})", 2 * i + 1, 2 * i + 2))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!("SELECT repo, number FROM prs WHERE (repo, number) IN ({ph})");
            let mut stmt = self.conn.prepare(&sql)?;
            let flat: Vec<&dyn rusqlite::ToSql> = chunk
                .iter()
                .flat_map(|(r, n)| [r as &dyn rusqlite::ToSql, n as &dyn rusqlite::ToSql])
                .collect();
            let rows = stmt
                .query_map(&*flat, |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out.extend(rows);
        }
        Ok(out)
    }

    /// 全部 PR 的 (repo, number)（本地模式手动刷新时逐个刷新 GitHub 状态用）。
    pub fn list_pr_keys(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare("SELECT repo, number FROM prs")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 当前 head 的 diff 缓存（repo, number, diff 文本）：回填 prs.additions/deletions 用。
    pub fn list_diff_cache(&self) -> Result<Vec<(String, i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.repo, d.number, d.diff FROM diff_cache d
             JOIN prs p ON p.repo=d.repo AND p.number=d.number AND p.head_sha=d.head_sha
             WHERE d.head_sha IS NOT NULL AND d.head_sha<>''",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 回填 PR 的增删行数（只填空值，已有值不动——GitHub files API 的真值优先）。
    pub fn fill_diff_sums_if_empty(
        &self,
        repo: &str,
        number: i64,
        adds: i64,
        dels: i64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE prs SET additions=?1, deletions=?2
             WHERE repo=?3 AND number=?4 AND additions IS NULL",
            params![adds, dels, repo, number],
        )?;
        Ok(())
    }

    /// 全部非空作者名（去重）：刷新时批量补 author_orgs 用。
    pub fn list_authors(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT author FROM prs WHERE author != ''")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 按作者回写公开组织成员关系（JSON 数组字符串；直改 DB，不进 outbox）。
    pub fn set_author_orgs(&self, author: &str, orgs: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE prs SET author_orgs=?1 WHERE author=?2",
            params![serde_json::to_string(orgs)?, author],
        )?;
        Ok(())
    }

    /// 回写 PR 级重要性评分；行不存在时不创建，返回 false。
    pub fn set_importance(
        &self,
        repo: &str,
        number: i64,
        score: &crate::importance::ImportanceScore,
        updated_at: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE prs SET importance_score=?1, importance_factors=?2,
                importance_version=?3, importance_updated_at=?4,
                importance_method=?5, importance_input_hash=?6
             WHERE repo=?7 AND number=?8",
            params![
                score.score,
                serde_json::to_string(&score.factors)?,
                score.scoring_version,
                normalize_timestamp(updated_at),
                score.method,
                score.input_hash,
                repo,
                number,
            ],
        )?;
        Ok(n > 0)
    }

    pub fn set_importance_if_current(
        &self,
        repo: &str,
        number: i64,
        score: &crate::importance::ImportanceScore,
        updated_at: &str,
        expected_input_hash: Option<&str>,
        expected_method: Option<&str>,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE prs SET importance_score=?1, importance_factors=?2,
                importance_version=?3, importance_updated_at=?4,
                importance_method=?5, importance_input_hash=?6
             WHERE repo=?7 AND number=?8
               AND (importance_input_hash=?9 OR (?9 IS NULL AND importance_input_hash IS NULL))
               AND (importance_method=?10 OR (?10 IS NULL AND importance_method IS NULL))",
            params![
                score.score,
                serde_json::to_string(&score.factors)?,
                score.scoring_version,
                normalize_timestamp(updated_at),
                score.method,
                score.input_hash,
                repo,
                number,
                expected_input_hash,
                expected_method,
            ],
        )?;
        Ok(n > 0)
    }

    /// 整体回写指派人（GitHub 元数据回填，不属于本地策展改动，不进 outbox）。
    pub fn set_pr_assignees(&self, repo: &str, number: i64, assignees: &[String]) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE prs SET assignees=?1 WHERE repo=?2 AND number=?3",
            params![serde_json::to_string(assignees)?, repo, number],
        )?;
        Ok(n > 0)
    }

    pub fn set_pr_ci_status(
        &self,
        repo: &str,
        number: i64,
        head_sha: &str,
        status: Option<&str>,
        updated_at: Option<&str>,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE prs SET ci_status=?1, ci_head_sha=?2,
                updated_at=COALESCE(?3, updated_at)
             WHERE repo=?4 AND number=?5",
            params![
                status,
                head_sha,
                updated_at.map(normalize_timestamp),
                repo,
                number
            ],
        )?;
        Ok(n > 0)
    }

    /// 只补空缺字段（Inbox「+ 预评审」入库的行缺 author/head_sha 等）：
    /// 空/NULL 才写入，已有值一律不动；行不存在返回 false。
    pub fn fill_pr_meta_if_empty(
        &self,
        repo: &str,
        number: i64,
        author: &str,
        url: &str,
        head_sha: &str,
        title: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE prs SET
                author   = CASE WHEN author   IS NULL OR author   = '' THEN ?1 ELSE author   END,
                url      = CASE WHEN url      IS NULL OR url      = '' THEN ?2 ELSE url      END,
                head_sha = CASE WHEN head_sha IS NULL OR head_sha = '' THEN ?3 ELSE head_sha END,
                title    = CASE WHEN title    IS NULL OR title    = '' THEN ?4 ELSE title    END
             WHERE repo=?5 AND number=?6",
            params![author, url, head_sha, title, repo, number],
        )?;
        Ok(n > 0)
    }

    // ── 本地改动（立即生效 + 入队 outbox 待推送） ──
    pub fn local_pr_update(
        &self,
        repo: &str,
        number: i64,
        field: &str,
        value: &serde_json::Value,
    ) -> Result<()> {
        self.local_pr_update_scoped(
            DEFAULT_SYNC_ENDPOINT,
            DEFAULT_SYNC_GENERATION,
            repo,
            number,
            field,
            value,
        )
    }

    pub fn local_pr_update_scoped(
        &self,
        endpoint: &str,
        generation: i64,
        repo: &str,
        number: i64,
        field: &str,
        value: &serde_json::Value,
    ) -> Result<()> {
        // 未知字段在动库之前拒绝（不参与事务）
        if !matches!(
            field,
            "status" | "tags" | "priority" | "on_board" | "pinned"
        ) {
            anyhow::bail!("unknown field {field}");
        }
        // UPDATE prs + INSERT outbox 必须同生共死（unchecked_transaction：
        // &self 语义，本函数内无嵌套事务/无并发借用同一连接的其他事务）
        let tx = self.conn.unchecked_transaction()?;
        match field {
            "status" => {
                tx.execute(
                    "UPDATE prs SET status=?1, updated_at=?2 WHERE repo=?3 AND number=?4",
                    params![value.as_str().unwrap_or("pending"), now(), repo, number],
                )?;
            }
            "tags" => {
                tx.execute(
                    "UPDATE prs SET tags=?1, updated_at=?2 WHERE repo=?3 AND number=?4",
                    params![serde_json::to_string(value)?, now(), repo, number],
                )?;
            }
            _ => {
                // priority | on_board | pinned（上面已校验白名单，format! 无注入面）
                tx.execute(
                    &format!(
                        "UPDATE prs SET {field}=?1, updated_at=?2 WHERE repo=?3 AND number=?4"
                    ),
                    params![value.as_i64().unwrap_or(0), now(), repo, number],
                )?;
            }
        }
        // 入队待推送
        tx.execute(
            "INSERT INTO outbox(kind, payload, created_at, endpoint, generation)
             VALUES ('pr', ?1, ?2, ?3, ?4)",
            params![
                serde_json::to_string(&serde_json::json!({
                    "repo": repo, "number": number, field: value,
                    "client_updated_at": now(),
                }))?,
                now(),
                endpoint,
                generation,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 读取 outbox 全部待推送条目（id 升序）。损坏的 payload（非合法 JSON）
    /// 跳过并告警——unwrap_or_default 的 Null 会推送 repo=""/number=0 的垃圾。
    pub fn outbox_drain(&self) -> Result<Vec<(i64, serde_json::Value)>> {
        self.outbox_drain_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION)
    }

    pub fn outbox_drain_scoped(
        &self,
        endpoint: &str,
        generation: i64,
    ) -> Result<Vec<(i64, serde_json::Value)>> {
        self.outbox_drain_query(endpoint, Some(generation))
    }

    pub fn outbox_drain_for_sync(&self, endpoint: &str) -> Result<Vec<(i64, serde_json::Value)>> {
        self.claim_unscoped_pending(endpoint)?;
        self.outbox_drain_query(endpoint, None)
    }

    fn outbox_drain_query(
        &self,
        endpoint: &str,
        generation: Option<i64>,
    ) -> Result<Vec<(i64, serde_json::Value)>> {
        let scope = generation
            .map(|generation| format!(" AND generation={generation}"))
            .unwrap_or_default();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, payload FROM outbox WHERE endpoint=?1{scope} ORDER BY id"
        ))?;
        let rows = stmt
            .query_map(params![endpoint], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, p)| match serde_json::from_str(&p) {
                Ok(v) => Some((id, v)),
                Err(e) => {
                    tracing::warn!("outbox #{id} payload 损坏，跳过推送：{e}");
                    None
                }
            })
            .collect())
    }

    pub fn outbox_remove(&self, id: i64) -> Result<()> {
        self.outbox_remove_scoped(DEFAULT_SYNC_ENDPOINT, DEFAULT_SYNC_GENERATION, id)
    }

    pub fn outbox_remove_scoped(&self, endpoint: &str, generation: i64, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM outbox WHERE id=?1 AND endpoint=?2 AND generation=?3",
            params![id, endpoint, generation],
        )?;
        Ok(())
    }

    pub fn outbox_remove_for_sync(&self, endpoint: &str, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM outbox WHERE id=?1 AND endpoint=?2",
            params![id, endpoint],
        )?;
        Ok(())
    }

    pub fn reapply_pending_pr_updates(&self, outbox: &[(i64, serde_json::Value)]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (_, payload) in outbox {
            let repo = payload["repo"].as_str().unwrap_or("");
            let number = payload["number"].as_i64().unwrap_or(0);
            if repo.is_empty() || number <= 0 {
                continue;
            }
            for field in ["status", "tags", "priority", "on_board", "pinned"] {
                if payload.get(field).is_none() {
                    continue;
                }
                match field {
                    "status" => {
                        tx.execute(
                            "UPDATE prs SET status=?1 WHERE repo=?2 AND number=?3",
                            params![payload[field].as_str().unwrap_or("pending"), repo, number],
                        )?;
                    }
                    "tags" => {
                        tx.execute(
                            "UPDATE prs SET tags=?1 WHERE repo=?2 AND number=?3",
                            params![serde_json::to_string(&payload[field])?, repo, number],
                        )?;
                    }
                    _ => {
                        tx.execute(
                            &format!("UPDATE prs SET {field}=?1 WHERE repo=?2 AND number=?3"),
                            params![payload[field].as_i64().unwrap_or(0), repo, number],
                        )?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ── 跨档案复制 ──

    /// 单个 PR 的全部原始字段（显式列名；跨档案复制的数据源——list_prs 的联表视图
    /// 缺 head_sha/extras_updated_at，不能用来复制）。产出形状与 upsert 系输入兼容。
    pub fn get_pr_full(&self, repo: &str, number: i64) -> Result<Option<serde_json::Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT repo, number, title, author, url, head_sha, status, tags, role,
                on_board, priority, pinned, ci_status, review_decision, turn, updated_at,
                recent_commits, extras_detail, extras_updated_at, source, author_orgs,
                additions, deletions, importance_score, importance_factors,
                importance_version, importance_updated_at, importance_method,
                importance_input_hash, assignees, ci_head_sha
             FROM prs WHERE repo=?1 AND number=?2",
        )?;
        let mut rows = stmt.query(params![repo, number])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(serde_json::json!({
            "repo": r.get::<_, String>(0)?,
            "number": r.get::<_, i64>(1)?,
            "title": r.get::<_, Option<String>>(2)?,
            "author": r.get::<_, Option<String>>(3)?,
            "url": r.get::<_, Option<String>>(4)?,
            "head_sha": r.get::<_, Option<String>>(5)?,
            "status": r.get::<_, String>(6)?,
            "tags": r.get::<_, String>(7)?,
            "role": r.get::<_, String>(8)?,
            "on_board": r.get::<_, i64>(9)?,
            "priority": r.get::<_, i64>(10)?,
            "pinned": r.get::<_, i64>(11)?,
            "ci_status": r.get::<_, Option<String>>(12)?,
            "review_decision": r.get::<_, Option<String>>(13)?,
            "turn": r.get::<_, Option<String>>(14)?,
            "updated_at": r.get::<_, Option<String>>(15)?,
            "recent_commits": r.get::<_, String>(16)?,
            "extras_detail": r.get::<_, Option<String>>(17)?,
            "extras_updated_at": r.get::<_, Option<String>>(18)?,
            "source": r.get::<_, String>(19)?,
            "author_orgs": r.get::<_, String>(20)?,
            "additions": r.get::<_, Option<i64>>(21)?,
            "deletions": r.get::<_, Option<i64>>(22)?,
            "importance_score": r.get::<_, Option<f64>>(23)?,
            "importance_factors": r.get::<_, String>(24)?,
            "importance_version": r.get::<_, Option<String>>(25)?,
            "importance_updated_at": r.get::<_, Option<String>>(26)?,
            "importance_method": r.get::<_, Option<String>>(27)?,
            "importance_input_hash": r.get::<_, Option<String>>(28)?,
            "assignees": r.get::<_, String>(29)?,
            "ci_head_sha": r.get::<_, Option<String>>(30)?,
        })))
    }

    /// 一个 PR 的全部评审记录（reviews 主键含 head_sha，同一 PR 可能多条）。
    /// 产出形状与 upsert_review 输入兼容（字符串列透传，json_or_str/COALESCE 路径已兼容）。
    pub fn list_reviews_of(&self, repo: &str, number: i64) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT repo, number, head_sha, score, dimensions, summary, flagged_files,
                reviewed_at, high_value, oversized, files_changed, additions, deletions,
                size_label, comments, scoring_version, input_hash, status
             FROM reviews WHERE repo=?1 AND number=?2 ORDER BY reviewed_at, head_sha",
        )?;
        let rows = stmt
            .query_map(params![repo, number], |r| {
                Ok(serde_json::json!({
                    "repo": r.get::<_, String>(0)?,
                    "number": r.get::<_, i64>(1)?,
                    "head_sha": r.get::<_, String>(2)?,
                    "score": r.get::<_, Option<f64>>(3)?,
                    "dimensions": r.get::<_, Option<String>>(4)?,
                    "summary": r.get::<_, Option<String>>(5)?,
                    "flagged_files": r.get::<_, Option<String>>(6)?,
                    "reviewed_at": r.get::<_, Option<String>>(7)?,
                    "high_value": r.get::<_, i64>(8)?,
                    "oversized": r.get::<_, i64>(9)?,
                    "files_changed": r.get::<_, Option<i64>>(10)?,
                    "additions": r.get::<_, Option<i64>>(11)?,
                    "deletions": r.get::<_, Option<i64>>(12)?,
                    "size_label": r.get::<_, Option<String>>(13)?,
                    "comments": r.get::<_, Option<String>>(14)?,
                    "scoring_version": r.get::<_, String>(15)?,
                    "input_hash": r.get::<_, Option<String>>(16)?,
                    "status": r.get::<_, String>(17)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 仅当目标库不存在该 PR 时插入（跨档案复制用）。已存在则整行不动——
    /// 目标档案的 pinned/priority/on_board/status 等本地策展状态绝不能被源覆盖。
    /// 返回 true = 本次新插入。
    pub fn insert_pr_if_absent(&self, p: &serde_json::Value) -> Result<bool> {
        let importance_factors = match &p["importance_factors"] {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(_) => serde_json::to_string(&p["importance_factors"])?,
            _ => "[]".to_string(),
        };
        let ci_head_sha = p["ci_head_sha"].as_str().or_else(|| {
            (!p["ci_status"].is_null())
                .then(|| p["head_sha"].as_str())
                .flatten()
        });
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO prs(repo, number, title, author, url, head_sha, status, tags, role,
                on_board, priority, pinned, ci_status, review_decision, turn, updated_at,
                recent_commits, extras_detail, extras_updated_at, source, author_orgs,
                additions, deletions, importance_score, importance_factors,
                importance_version, importance_updated_at, importance_method,
                importance_input_hash, assignees, ci_head_sha)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                COALESCE(?21, '[]'),?22,?23,?24,?25,?26,?27,?28,?29,COALESCE(?30, '[]'),?31)",
            params![
                p["repo"].as_str().unwrap_or(""),
                p["number"].as_i64().unwrap_or(0),
                p["title"].as_str(),
                p["author"].as_str(),
                p["url"].as_str(),
                p["head_sha"].as_str(),
                p["status"].as_str().unwrap_or("pending"),
                p["tags"].as_str().unwrap_or("[]"),
                p["role"].as_str().unwrap_or("reviewer"),
                p["on_board"].as_i64().unwrap_or(0),
                p["priority"].as_i64().unwrap_or(0),
                p["pinned"].as_i64().unwrap_or(0),
                p["ci_status"].as_str(),
                p["review_decision"].as_str(),
                p["turn"].as_str(),
                p["updated_at"].as_str().map(normalize_timestamp),
                p["recent_commits"].as_str().unwrap_or("[]"),
                p["extras_detail"].as_str(),
                p["extras_updated_at"].as_str().map(normalize_timestamp),
                p["source"].as_str().unwrap_or("github"),
                json_array_or_str(&p["author_orgs"]),
                p["additions"].as_i64(),
                p["deletions"].as_i64(),
                p["importance_score"].as_f64(),
                importance_factors,
                p["importance_version"].as_str(),
                p["importance_updated_at"].as_str().map(normalize_timestamp),
                p["importance_method"].as_str(),
                p["importance_input_hash"].as_str(),
                json_array_or_str(&p["assignees"]),
                ci_head_sha,
            ],
        )?;
        Ok(n > 0)
    }

    /// 跨档案复制：keys 指定的 PR 行 + 各自全部普通评审写入 dst。
    /// prs 走 insert_pr_if_absent（目标已有行整行跳过，本地策展状态不动）。
    /// 评审按目标 endpoint 走 upsert_local_review_scoped（同 head_sha 幂等，comments COALESCE 安全）。
    /// 返回 (新插入 PR 数, 已存在跳过数, 复制普通评审数)。
    pub fn copy_prs_to(
        src: &Db,
        dst: &Db,
        keys: &[(String, i64)],
    ) -> Result<(usize, usize, usize)> {
        Self::copy_prs_to_scoped(src, dst, DEFAULT_SYNC_ENDPOINT, keys)
    }

    pub fn copy_prs_to_scoped(
        src: &Db,
        dst: &Db,
        endpoint: &str,
        keys: &[(String, i64)],
    ) -> Result<(usize, usize, usize)> {
        // 先全部从源库读出（纯读，无需事务；复制中途源库变化最多拿到稍旧的行，可接受）
        let mut prs = Vec::new();
        let mut reviews = Vec::new();
        for (repo, number) in keys {
            if let Some(p) = src.get_pr_full(repo, *number)? {
                prs.push(p);
            }
            reviews.extend(src.list_reviews_of(repo, *number)?);
        }
        let _tx = dst.conn.unchecked_transaction()?;
        let mut inserted = 0usize;
        for p in &prs {
            if dst.insert_pr_if_absent(p)? {
                inserted += 1;
            }
        }
        for r in &reviews {
            dst.upsert_local_review_scoped(endpoint, DEFAULT_SYNC_GENERATION, r)?;
        }
        crate::review::store::copy_runs_to(src, dst, keys)?;
        _tx.commit()?;
        Ok((inserted, prs.len() - inserted, reviews.len()))
    }

    // ── 删除 / 墓碑（local 模式） ──

    /// 批量删除 PR：墓碑 + prs + reviews + diff_cache 一个事务。
    /// 返回实际删除的 PR 行数（墓碑对全部 keys 记账——已不存在的键删了也安全）。
    pub fn delete_prs(&self, keys: &[(String, i64)]) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut deleted = 0usize;
        for (repo, number) in keys {
            self.conn.execute(
                "INSERT OR REPLACE INTO deleted_prs(repo, number, deleted_at) VALUES (?1,?2,?3)",
                params![repo, number, now()],
            )?;
            deleted += self.conn.execute(
                "DELETE FROM prs WHERE repo=?1 AND number=?2",
                params![repo, number],
            )?;
            self.conn.execute(
                "DELETE FROM reviews WHERE repo=?1 AND number=?2",
                params![repo, number],
            )?;
            self.conn.execute(
                "DELETE FROM diff_cache WHERE repo=?1 AND number=?2",
                params![repo, number],
            )?;
            tx.execute(
                "DELETE FROM review_role_results WHERE run_id IN (
                    SELECT id FROM review_runs WHERE repo=?1 AND number=?2)",
                params![repo, number],
            )?;
            for table in ["review_messages", "review_runs"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE repo=?1 AND number=?2"),
                    params![repo, number],
                )?;
            }
            for table in [
                "agent_decisions",
                "agent_findings",
                "agent_review_runs",
                "agent_reviews",
            ] {
                if table_exists(&tx, table)? {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE repo=?1 AND number=?2"),
                        params![repo, number],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// 墓碑查询：该 (repo, number) 是否已被本地删除。
    /// 所有「自动/半自动」插入 prs 的路径（如 Inbox + 预评审）必须先过这关。
    pub fn is_tombstoned(&self, repo: &str, number: i64) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM deleted_prs WHERE repo=?1 AND number=?2",
            params![repo, number],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 带墓碑守卫的 upsert：已删除的 PR 返回 Ok(false) 不插入（显式复制 copy_prs_to
    /// 不走这里——跨档案复制是明确的用户意图，允许复活）。
    pub fn upsert_pr_unless_tombstoned(&self, p: &serde_json::Value) -> Result<bool> {
        if self.is_tombstoned(
            p["repo"].as_str().unwrap_or(""),
            p["number"].as_i64().unwrap_or(0),
        )? {
            return Ok(false);
        }
        self.upsert_pr(p)?;
        Ok(true)
    }

    /// Inbox / URL 入库：墓碑检查与“不存在才插入”放在同一事务，返回真实新增结果。
    pub fn insert_pr_from_inbox(&self, p: &serde_json::Value) -> Result<InsertPrOutcome> {
        let tx = self.conn.unchecked_transaction()?;
        if self.is_tombstoned(
            p["repo"].as_str().unwrap_or(""),
            p["number"].as_i64().unwrap_or(0),
        )? {
            return Ok(InsertPrOutcome::Tombstoned);
        }
        let inserted = self.insert_pr_if_absent(p)?;
        tx.commit()?;
        Ok(if inserted {
            InsertPrOutcome::Inserted
        } else {
            InsertPrOutcome::AlreadyExists
        })
    }

    pub fn tombstone_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM deleted_prs", [], |r| r.get(0))?)
    }

    /// 清空墓碑（「清空删除记录」入口）：之后刷新/手动加入可正常回库。
    /// 返回清掉的条数。
    pub fn clear_tombstones(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM deleted_prs", [])?)
    }

    // ── diff 缓存 ──
    pub fn get_diff(&self, repo: &str, number: i64) -> Result<Option<String>> {
        let Some(head_sha) = self.pr_head_sha(repo, number)?.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        self.get_diff_for_head(repo, number, &head_sha)
    }

    pub fn get_diff_for_head(
        &self,
        repo: &str,
        number: i64,
        head_sha: &str,
    ) -> Result<Option<String>> {
        if head_sha.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT diff FROM diff_cache
             WHERE repo=?1 AND number=?2 AND head_sha=?3",
        )?;
        let mut rows = stmt.query(params![repo, number, head_sha])?;
        Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
    }

    /// 兼容入口：写入时绑定 PR 当前 head；网络调用方应在请求前捕获 head 并调用 put_diff_for_head。
    pub fn put_diff(&self, repo: &str, number: i64, diff: &str) -> Result<()> {
        let head_sha = self
            .pr_head_sha(repo, number)?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("diff 缓存缺少 PR head_sha：{repo} #{number}"))?;
        self.put_diff_for_head(repo, number, &head_sha, diff)
    }

    pub fn put_diff_for_head(
        &self,
        repo: &str,
        number: i64,
        head_sha: &str,
        diff: &str,
    ) -> Result<()> {
        anyhow::ensure!(!head_sha.is_empty(), "diff 缓存 head_sha 不能为空");
        self.conn.execute(
            "INSERT INTO diff_cache(repo, number, diff, fetched_at, head_sha)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(repo, number) DO UPDATE SET diff=excluded.diff,
                fetched_at=excluded.fetched_at, head_sha=excluded.head_sha",
            params![repo, number, diff, now(), head_sha],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr_json(repo: &str, n: i64, title: &str) -> serde_json::Value {
        serde_json::json!({
            "repo": repo, "number": n, "title": title, "author": "a", "url": "u",
            "head_sha": "s", "status": "pending", "updated_at": "2026-01-01T00:00:00",
        })
    }

    #[test]
    fn upsert_pr_idempotent() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows.len(), 1);
        // 更新标题 → 覆盖而非新增
        db.upsert_pr(&pr_json("o/r", 1, "t2")).unwrap();
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "t2");
        // 未带 source 字段 → 默认 'github'
        assert_eq!(rows[0]["source"], "github");
    }

    #[test]
    fn author_orgs_roundtrip_and_upsert_merge_semantics() {
        let db = Db::open_memory().unwrap();
        let mut array = pr_json("o/r", 1, "array");
        array["author_orgs"] = serde_json::json!(["moonshot", "rust"]);
        db.upsert_pr(&array).unwrap();
        assert_eq!(
            db.list_prs(&[]).unwrap()[0]["author_orgs"],
            r#"["moonshot","rust"]"#
        );

        let mut string = pr_json("o/r", 1, "string");
        string["author_orgs"] = serde_json::json!(r#"["kimi"]"#);
        db.upsert_pr(&string).unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "missing")).unwrap();
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["author_orgs"],
            r#"["kimi"]"#
        );

        let mut empty = pr_json("o/r", 1, "empty");
        empty["author_orgs"] = serde_json::json!([]);
        db.upsert_pr(&empty).unwrap();
        assert_eq!(db.list_prs(&[]).unwrap()[0]["author_orgs"], "[]");
    }

    #[test]
    fn assignees_roundtrip_and_upsert_merge_semantics() {
        let db = Db::open_memory().unwrap();
        let mut array = pr_json("o/r", 1, "array");
        array["assignees"] = serde_json::json!(["alice", "bob"]);
        db.upsert_pr(&array).unwrap();
        assert_eq!(
            db.list_prs(&[]).unwrap()[0]["assignees"],
            serde_json::json!(r#"["alice","bob"]"#)
        );

        let mut string = pr_json("o/r", 1, "string");
        string["assignees"] = serde_json::json!(r#"["carol"]"#);
        db.upsert_pr(&string).unwrap();
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["assignees"],
            r#"["carol"]"#
        );

        db.upsert_pr(&pr_json("o/r", 1, "missing")).unwrap();
        let mut null = pr_json("o/r", 1, "null");
        null["assignees"] = serde_json::Value::Null;
        db.upsert_pr(&null).unwrap();
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["assignees"],
            r#"["carol"]"#
        );

        let mut empty = pr_json("o/r", 1, "empty");
        empty["assignees"] = serde_json::json!([]);
        db.upsert_pr(&empty).unwrap();
        assert_eq!(db.list_prs(&[]).unwrap()[0]["assignees"], "[]");

        let replacements = vec!["dave".to_string(), "erin".to_string()];
        assert!(db.set_pr_assignees("o/r", 1, &replacements).unwrap());
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["assignees"],
            r#"["dave","erin"]"#
        );
        assert!(!db.set_pr_assignees("o/r", 99, &replacements).unwrap());
        assert!(db.outbox_drain().unwrap().is_empty());
    }

    fn pr_json_src(repo: &str, n: i64, title: &str, source: &str) -> serde_json::Value {
        let mut v = pr_json(repo, n, title);
        v["source"] = serde_json::json!(source);
        v
    }

    fn source_of(db: &Db, n: i64) -> String {
        let rows = db.list_prs(&[]).unwrap();
        rows.iter().find(|r| r["number"] == n).unwrap()["source"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn source_merge_rules() {
        let db = Db::open_memory().unwrap();
        // server 赢 github（后到的 server 覆盖；先到的 server 不被 github 降级）
        db.upsert_pr(&pr_json_src("o/r", 1, "t", "github")).unwrap();
        db.upsert_pr(&pr_json_src("o/r", 1, "t", "server")).unwrap();
        assert_eq!(source_of(&db, 1), "server");
        db.upsert_pr(&pr_json_src("o/r", 1, "t", "github")).unwrap();
        assert_eq!(source_of(&db, 1), "server");
        // inbox 保留：github 不降级 inbox，后到的 inbox 升级 github
        db.upsert_pr(&pr_json_src("o/r", 2, "t", "inbox")).unwrap();
        db.upsert_pr(&pr_json_src("o/r", 2, "t", "github")).unwrap();
        assert_eq!(source_of(&db, 2), "inbox");
        db.upsert_pr(&pr_json_src("o/r", 3, "t", "github")).unwrap();
        db.upsert_pr(&pr_json_src("o/r", 3, "t", "inbox")).unwrap();
        assert_eq!(source_of(&db, 3), "inbox");
        // server 赢 inbox
        db.upsert_pr(&pr_json_src("o/r", 3, "t", "server")).unwrap();
        assert_eq!(source_of(&db, 3), "server");
        // 缺省 source 字段（老调用方）写入 'github'，且不降级已有 server
        db.upsert_pr(&pr_json("o/r", 3, "t")).unwrap();
        assert_eq!(source_of(&db, 3), "server");
        db.upsert_pr(&pr_json("o/r", 4, "t")).unwrap();
        assert_eq!(source_of(&db, 4), "github");
    }

    #[test]
    fn list_prs_filter_by_source() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json_src("o/r", 1, "srv", "server"))
            .unwrap();
        db.upsert_pr(&pr_json_src("o/r", 2, "inbox", "inbox"))
            .unwrap();
        db.upsert_pr(&pr_json_src("o/r", 3, "gh", "github"))
            .unwrap();
        // 空过滤 = 全部（本地模式）
        assert_eq!(db.list_prs(&[]).unwrap().len(), 3);
        // sync 模式：server + inbox
        let rows = db.list_prs(&["server", "inbox"]).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r["number"] == 1 || r["number"] == 2));
        // 单一来源
        let rows = db.list_prs(&["server"]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "srv");
        // 无匹配来源
        assert_eq!(db.list_prs(&["nope"]).unwrap().len(), 0);
    }

    fn importance_fixture() -> crate::importance::ImportanceScore {
        crate::importance::ImportanceScore {
            score: 8.3,
            raw_score: 83,
            scoring_version: "test-v1",
            factors: vec![crate::importance::ImportanceFactor {
                group: "how_bad",
                key: "severity",
                points: 30,
                max_points: 30,
                evidence: "security label".to_string(),
            }],
            method: "test-rules".to_string(),
            input_hash: "test-input-hash".to_string(),
        }
    }

    #[test]
    fn migrate_adds_importance_columns_idempotently() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-mig-importance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(MIGRATE_V2).unwrap();
            conn.execute_batch(
                "INSERT INTO prs(repo, number, title) VALUES ('o/r', 1, 'old');
                 PRAGMA user_version = 7;",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let version: i32 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let row = &db.list_prs(&[]).unwrap()[0];
        assert!(row["importance_score"].is_null());
        assert_eq!(row["importance_factors"], serde_json::json!([]));
        assert!(row["importance_version"].is_null());
        assert!(row["importance_updated_at"].is_null());
        assert!(row["importance_method"].is_null());
        assert!(row["importance_input_hash"].is_null());
        db.set_importance("o/r", 1, &importance_fixture(), "2026-11-27T00:00:00Z")
            .unwrap();
        drop(db);

        let db = Db::open(&path).unwrap();
        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["importance_score"], 8.3);
        assert_eq!(row["importance_version"], "test-v1");
        assert_eq!(row["importance_method"], "test-rules");
        assert_eq!(row["importance_input_hash"], "test-input-hash");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_importance_updates_existing_row_and_list_preserves_quality_score() {
        let db = Db::open_memory().unwrap();
        let score = importance_fixture();
        assert!(
            !db.set_importance("o/r", 99, &score, "2026-11-27T00:00:00Z")
                .unwrap()
        );
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        let mut review = review_json("o/r", 1, "s", 7.0);
        review["dimensions"] = serde_json::json!({
            "readability": 7,
            "correctness_risk": 7,
            "test_coverage": 7,
            "security": 7
        });
        review["scoring_version"] = serde_json::json!(REVIEW_SCORING_VERSION);
        db.upsert_review(&review).unwrap();
        assert!(
            db.set_importance("o/r", 1, &score, "2026-11-27T00:00:00Z")
                .unwrap()
        );

        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["score"], 7.0);
        assert_eq!(row["importance_score"], 8.3);
        assert_eq!(row["importance_version"], "test-v1");
        assert_eq!(row["importance_updated_at"], "2026-11-27T00:00:00Z");
        assert_eq!(row["importance_method"], "test-rules");
        assert_eq!(row["importance_input_hash"], "test-input-hash");
        let factors = row["importance_factors"].as_array().unwrap();
        assert_eq!(factors.len(), 1);
        assert_eq!(factors[0]["key"], "severity");
        assert_eq!(factors[0]["evidence"], "security label");
    }

    #[test]
    fn upsert_pr_without_importance_preserves_existing_score() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "before")).unwrap();
        db.set_importance("o/r", 1, &importance_fixture(), "2026-11-27T00:00:00Z")
            .unwrap();

        db.upsert_pr(&pr_json("o/r", 1, "after")).unwrap();

        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["title"], "after");
        assert_eq!(row["importance_score"], 8.3);
        assert_eq!(row["importance_factors"][0]["key"], "severity");
        assert_eq!(row["importance_version"], "test-v1");
        assert_eq!(row["importance_updated_at"], "2026-11-27T00:00:00Z");
        assert_eq!(row["importance_method"], "test-rules");
        assert_eq!(row["importance_input_hash"], "test-input-hash");
    }

    #[test]
    fn copy_pr_carries_importance_and_insert_accepts_missing_fields() {
        let src = Db::open_memory().unwrap();
        let dst = Db::open_memory().unwrap();
        src.upsert_pr(&pr_json("o/r", 1, "source")).unwrap();
        src.set_importance("o/r", 1, &importance_fixture(), "2026-11-27T00:00:00Z")
            .unwrap();

        let (inserted, skipped, reviews) =
            Db::copy_prs_to(&src, &dst, &[("o/r".to_string(), 1)]).unwrap();
        assert_eq!((inserted, skipped, reviews), (1, 0, 0));
        let copied = dst.get_pr_full("o/r", 1).unwrap().unwrap();
        assert_eq!(copied["importance_score"], 8.3);
        assert_eq!(
            copied["importance_factors"],
            serde_json::to_string(&importance_fixture().factors).unwrap()
        );
        assert_eq!(copied["importance_version"], "test-v1");
        assert_eq!(copied["importance_updated_at"], "2026-11-27T00:00:00Z");
        assert_eq!(copied["importance_method"], "test-rules");
        assert_eq!(copied["importance_input_hash"], "test-input-hash");

        assert!(
            dst.insert_pr_if_absent(&pr_json("o/r", 2, "legacy input"))
                .unwrap()
        );
        let rows = dst.list_prs(&[]).unwrap();
        let legacy = rows.iter().find(|row| row["number"] == 2).unwrap();
        assert!(legacy["importance_score"].is_null());
        assert_eq!(legacy["importance_factors"], serde_json::json!([]));
        assert!(legacy["importance_method"].is_null());
        assert!(legacy["importance_input_hash"].is_null());
    }

    #[test]
    fn migrate_v10_normalizes_existing_cache_scores_ci_and_timestamps() {
        let dir = std::env::temp_dir().join(format!("prdesk-db-mig-v10-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(MIGRATE_V2).unwrap();
            conn.execute_batch(
                r#"
                INSERT INTO prs(repo, number, head_sha, ci_status, updated_at)
                VALUES ('o/r', 1, 'h1', 'success', '2026-01-01T20:00:00+08:00');
                INSERT INTO prs(repo, number, head_sha, updated_at)
                VALUES ('o/r', 2, 'h2', '2026-01-01 12:30:00');
                INSERT INTO reviews(repo, number, head_sha, score, dimensions, high_value, reviewed_at)
                VALUES ('o/r', 1, 'h1', 0,
                    '{"readability":10,"correctness_risk":10,"test_coverage":10,"security":10}',
                    0, '2026-01-01 12:00:00');
                INSERT INTO todos(id, text, updated_at) VALUES (1, 'todo', '2026-01-01T12:00:00');
                INSERT INTO diff_cache(repo, number, diff, fetched_at)
                VALUES ('o/r', 1, 'legacy diff', '2026-01-01 12:00:00');
                INSERT INTO outbox(kind, payload, created_at) VALUES (
                    'pr', '{"repo":"o/r","number":1,"pinned":1}', '2026-01-01 12:00:00');
                PRAGMA user_version=9;
                "#,
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let prs = db.list_prs(&[]).unwrap();
        assert_eq!(prs[0]["number"], 2, "归一化后的 UTC 时间必须可排序");
        let pr = prs.iter().find(|p| p["number"] == 1).unwrap();
        assert_eq!(pr["updated_at"], "2026-01-01T12:00:00Z");
        assert_eq!(pr["ci_status"], "success");
        assert_eq!(pr["ci_head_sha"], "h1");
        assert!(db.get_diff("o/r", 1).unwrap().is_none());
        assert!(db.list_diff_cache().unwrap().is_empty());
        let review = db.get_review("o/r", 1).unwrap().unwrap();
        assert_eq!(review["score"], 10.0);
        assert_eq!(review["scoring_version"], REVIEW_SCORING_VERSION);
        assert_eq!(review["input_hash"].as_str().unwrap().len(), 64);
        assert_eq!(review["reviewed_at"], "2026-01-01T12:00:00Z");
        let high_value: i64 = db
            .conn
            .query_row("SELECT high_value FROM reviews", [], |r| r.get(0))
            .unwrap();
        assert_eq!(high_value, 1);
        let todo_updated: String = db
            .conn
            .query_row("SELECT updated_at FROM todos", [], |r| r.get(0))
            .unwrap();
        assert_eq!(todo_updated, "2026-01-01T12:00:00Z");
        let diff_fetched: String = db
            .conn
            .query_row("SELECT fetched_at FROM diff_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(diff_fetched, "2026-01-01T12:00:00Z");
        assert_eq!(
            db.outbox_drain_for_sync("https://a.example").unwrap().len(),
            1,
            "v9 unscoped outbox 不得因升级而搁置"
        );
        assert_eq!(
            db.unpushed_reviews_for_sync("https://a.example")
                .unwrap()
                .len(),
            1,
            "v9 unscoped 评审不得因升级而搁置"
        );
        assert!(
            db.outbox_drain_for_sync("https://b.example")
                .unwrap()
                .is_empty()
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_captures_wal_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("prdesk-db-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source_path = dir.join("source.db");
        let backup_path = dir.join("nested").join("backup.db");
        let source = Db::open(&source_path).unwrap();
        source.upsert_pr(&pr_json("o/r", 1, "wal row")).unwrap();
        source
            .upsert_review(&review_json("o/r", 1, "h1", 8.0))
            .unwrap();

        backup_database(&source_path, &backup_path).unwrap();
        validate_database(&backup_path).unwrap();
        let backup = Db::open(&backup_path).unwrap();
        assert!(backup.pr_exists("o/r", 1).unwrap());
        assert_eq!(
            backup.list_reviews_of("o/r", 1).unwrap()[0]["head_sha"],
            "h1"
        );
        let integrity: String = backup
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");

        source
            .upsert_pr(&pr_json("o/r", 2, "after backup"))
            .unwrap();
        assert!(!backup.pr_exists("o/r", 2).unwrap());
        assert!(backup_database(&source_path, &backup_path).is_err());
        assert!(backup.pr_exists("o/r", 1).unwrap());
        drop(backup);
        drop(source);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_rejects_invalid_future_and_non_pr_desk_databases() {
        let dir = std::env::temp_dir().join(format!("prdesk-db-validate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text_path = dir.join("not-sqlite.db");
        std::fs::write(&text_path, "not a database").unwrap();
        assert!(validate_database(&text_path).is_err());

        let future_path = dir.join("future.db");
        Connection::open(&future_path)
            .unwrap()
            .execute_batch("PRAGMA user_version=999")
            .unwrap();
        assert!(validate_database(&future_path).is_err());

        let empty_path = dir.join("empty.db");
        Connection::open(&empty_path).unwrap();
        assert!(validate_database(&empty_path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_rejects_future_schema_before_wal_or_migration() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-future-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("future.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }

        assert!(Db::open(&path).is_err());
        assert!(!dir.join("future.db-wal").exists());
        let conn = Connection::open(&path).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION + 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_rejects_incomplete_base_schema() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-base-schema-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing_table = dir.join("missing-table.db");
        Connection::open(&missing_table)
            .unwrap()
            .execute_batch(&format!("{SCHEMA_V1} DROP TABLE outbox;"))
            .unwrap();
        assert!(validate_database(&missing_table).is_err());

        let missing_column = dir.join("missing-column.db");
        Connection::open(&missing_column)
            .unwrap()
            .execute_batch(&format!("{SCHEMA_V1} ALTER TABLE prs DROP COLUMN title;"))
            .unwrap();
        assert!(validate_database(&missing_column).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_adds_source_column_to_old_db() {
        // 模拟老库：prs 表无 source 列（含 v2 extras 列）→ Db::open 迁移后默认 'github'
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-mig-src-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE prs (
                    repo TEXT NOT NULL, number INTEGER NOT NULL, title TEXT, author TEXT,
                    url TEXT, head_sha TEXT, status TEXT NOT NULL DEFAULT 'pending',
                    tags TEXT NOT NULL DEFAULT '[]', role TEXT NOT NULL DEFAULT 'reviewer',
                    on_board INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 0,
                    pinned INTEGER NOT NULL DEFAULT 0, ci_status TEXT, review_decision TEXT,
                    turn TEXT, updated_at TEXT,
                    recent_commits TEXT NOT NULL DEFAULT '[]',
                    extras_detail TEXT, extras_updated_at TEXT,
                    PRIMARY KEY (repo, number)
                );
                -- reviews 表需存在（migrate 里的 reviews ALTER 假设表已建好）
                CREATE TABLE reviews (
                    repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL,
                    score REAL, dimensions TEXT, summary TEXT, flagged_files TEXT,
                    reviewed_at TEXT, high_value INTEGER NOT NULL DEFAULT 0,
                    oversized INTEGER NOT NULL DEFAULT 0, files_changed INTEGER,
                    additions INTEGER, deletions INTEGER, size_label TEXT,
                    pushed INTEGER NOT NULL DEFAULT 0, comments TEXT,
                    PRIMARY KEY (repo, number, head_sha)
                );
                INSERT INTO prs(repo, number, title, status) VALUES ('o/r', 1, 'old', 'pending');
                PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        // 老行迁移后 source='github'
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["source"], "github");
        // sync 过滤下不可见；可被 server upsert 升级
        assert_eq!(db.list_prs(&["server", "inbox"]).unwrap().len(), 0);
        db.upsert_pr(&pr_json_src("o/r", 1, "srv", "server"))
            .unwrap();
        assert_eq!(db.list_prs(&["server", "inbox"]).unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_adds_assignees_to_v7_db_idempotently() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-mig-assignees-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(MIGRATE_V2).unwrap();
            conn.execute_batch(
                "INSERT INTO prs(repo, number, title) VALUES ('o/r', 1, 'old');
                 PRAGMA user_version = 7;",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let version: i32 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(db.list_prs(&[]).unwrap()[0]["assignees"], "[]");
        assert!(
            db.set_pr_assignees("o/r", 1, &["alice".to_string()])
                .unwrap()
        );
        drop(db);

        let db = Db::open(&path).unwrap();
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["assignees"],
            r#"["alice"]"#
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cursor_roundtrip() {
        let db = Db::open_memory().unwrap();
        assert!(db.get_cursor().unwrap().is_none());
        db.set_cursor("2026-01-01T00:00:00").unwrap();
        assert_eq!(
            db.get_cursor().unwrap().as_deref(),
            Some("2026-01-01T00:00:00")
        );
        db.set_cursor("2026-01-02T00:00:00").unwrap();
        assert_eq!(
            db.get_cursor().unwrap().as_deref(),
            Some("2026-01-02T00:00:00")
        );
    }

    #[test]
    fn sync_scopes_isolate_cursors_and_outbox() {
        let db = Db::open_memory().unwrap();
        db.set_cursor("legacy").unwrap();
        db.set_cursor_scoped("https://a.example", 2, "a2").unwrap();
        db.set_cursor_scoped("https://a.example", 3, "a3").unwrap();
        db.set_cursor_scoped("https://b.example", 2, "b2").unwrap();
        assert_eq!(db.get_cursor().unwrap().as_deref(), Some("legacy"));
        assert_eq!(
            db.get_cursor_scoped("https://a.example", 2)
                .unwrap()
                .as_deref(),
            Some("a2")
        );
        assert_eq!(
            db.get_cursor_scoped("https://a.example", 3)
                .unwrap()
                .as_deref(),
            Some("a3")
        );
        assert_eq!(
            db.get_cursor_scoped("https://b.example", 2)
                .unwrap()
                .as_deref(),
            Some("b2")
        );

        db.local_pr_update("o/r", 1, "pinned", &serde_json::json!(1))
            .unwrap();
        db.local_pr_update_scoped(
            "https://a.example",
            2,
            "o/r",
            1,
            "priority",
            &serde_json::json!(3),
        )
        .unwrap();
        db.local_pr_update_scoped(
            "https://a.example",
            3,
            "o/r",
            1,
            "status",
            &serde_json::json!("reviewed"),
        )
        .unwrap();
        assert_eq!(db.outbox_drain().unwrap().len(), 1);
        let scoped = db.outbox_drain_scoped("https://a.example", 2).unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].1["priority"], 3);
        db.outbox_remove_scoped("https://a.example", 3, scoped[0].0)
            .unwrap();
        assert_eq!(
            db.outbox_drain_scoped("https://a.example", 2)
                .unwrap()
                .len(),
            1
        );
        db.outbox_remove_scoped("https://a.example", 2, scoped[0].0)
            .unwrap();
        assert!(
            db.outbox_drain_scoped("https://a.example", 2)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            db.outbox_drain_scoped("https://a.example", 3)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(db.outbox_drain().unwrap().len(), 1);
    }

    #[test]
    fn sync_pending_drains_old_generations_without_crossing_endpoints() {
        let db = Db::open_memory().unwrap();
        for (endpoint, generation, field) in [
            ("https://a.example", 2, "pinned"),
            ("https://a.example", 7, "priority"),
            ("https://b.example", 3, "status"),
        ] {
            db.local_pr_update_scoped(endpoint, generation, "o/r", 1, field, &serde_json::json!(1))
                .unwrap();
        }
        for (endpoint, generation, head) in [
            ("https://a.example", 2, "a-old"),
            ("https://a.example", 8, "a-new"),
            ("https://b.example", 4, "b"),
        ] {
            db.upsert_local_review_scoped(endpoint, generation, &review_json("o/r", 1, head, 7.0))
                .unwrap();
        }

        let outbox = db.outbox_drain_for_sync("https://a.example").unwrap();
        assert_eq!(outbox.len(), 2);
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT COUNT(*) FROM outbox WHERE endpoint='https://a.example' AND generation<>0",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );
        let reviews = db.unpushed_reviews_for_sync("https://a.example").unwrap();
        assert_eq!(reviews.len(), 2);
        assert_eq!(
            db.outbox_drain_for_sync("https://b.example").unwrap().len(),
            1
        );
        assert_eq!(
            db.unpushed_reviews_for_sync("https://b.example")
                .unwrap()
                .len(),
            1
        );

        for (id, _) in outbox {
            db.outbox_remove_for_sync("https://a.example", id).unwrap();
        }
        assert!(
            db.outbox_drain_for_sync("https://a.example")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            db.outbox_drain_for_sync("https://b.example").unwrap().len(),
            1
        );
    }

    #[test]
    fn unscoped_pending_claim_requires_no_other_endpoint_evidence() {
        let db = Db::open_memory().unwrap();
        db.local_pr_update("o/r", 1, "pinned", &serde_json::json!(1))
            .unwrap();
        db.upsert_local_review(&review_json("o/r", 1, "legacy", 8.0))
            .unwrap();
        db.set_cursor_scoped("https://b.example", 9, "b-cursor")
            .unwrap();

        assert!(
            db.outbox_drain_for_sync("https://a.example")
                .unwrap()
                .is_empty()
        );
        assert_eq!(db.outbox_drain().unwrap().len(), 1);
        assert!(
            db.unpushed_reviews_for_sync("https://a.example")
                .unwrap()
                .is_empty()
        );

        db.migrate_unscoped_pending("https://a.example").unwrap();
        assert_eq!(
            db.outbox_drain_for_sync("https://a.example").unwrap().len(),
            1
        );
        assert_eq!(
            db.unpushed_reviews_for_sync("https://a.example")
                .unwrap()
                .len(),
            1
        );
        assert!(
            db.outbox_drain_for_sync("https://b.example")
                .unwrap()
                .is_empty()
        );
        assert!(
            db.unpushed_reviews_for_sync("https://b.example")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn outbox_enqueue_drain_remove() {
        let db = Db::open_memory().unwrap();
        db.local_pr_update("o/r", 1, "pinned", &serde_json::json!(1))
            .unwrap();
        db.local_pr_update("o/r", 2, "priority", &serde_json::json!(2))
            .unwrap();
        let items = db.outbox_drain().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1["pinned"], 1);
        db.outbox_remove(items[0].0).unwrap();
        assert_eq!(db.outbox_drain().unwrap().len(), 1);
        // 本地已立即生效
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows.len(), 0); // 未 upsert 过的 PR 不存在（本测试只验证 outbox）
    }

    #[test]
    fn local_pr_update_batch_loop_writes_all_and_enqueues_all() {
        // 批量操作的底层语义：对选中集逐行 local_pr_update —— 每行 UPDATE 立即生效
        // 且每行进一条 outbox（同事务）；白名单外字段整批拒绝。
        let db = Db::open_memory().unwrap();
        for n in [1, 2, 3] {
            db.upsert_pr(&pr_json_src("o/r", n, &format!("t{n}"), "github"))
                .unwrap();
        }
        let keys: Vec<(String, i64)> = (1..=3).map(|n| ("o/r".to_string(), n)).collect();
        for (repo, number) in &keys {
            db.local_pr_update(repo, *number, "priority", &serde_json::json!(2))
                .unwrap();
        }
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r["priority"] == 2));
        let items = db.outbox_drain().unwrap();
        assert_eq!(items.len(), 3, "每行一条 outbox，待推送数 = 批量大小");
        assert!(items.iter().all(|(_, p)| p["priority"] == 2));
        // 白名单：未知字段拒绝且不进 outbox
        assert!(
            db.local_pr_update("o/r", 1, "evil_field", &serde_json::json!(1))
                .is_err()
        );
        assert_eq!(db.outbox_drain().unwrap().len(), 3);
    }

    #[test]
    fn copy_prs_to_carries_prs_and_reviews_without_clobbering_target() {
        // 跨档案复制：prs（全部字段，含 head_sha）+ 全部评审记录（一个 PR 可多 sha 多条）。
        // 目标已有行整行跳过（本地策展状态不动）；重复复制幂等。
        let src = Db::open_memory().unwrap();
        let dst = Db::open_memory().unwrap();
        let mut src_pr1 = pr_json_src("o/r", 1, "src pr1", "server");
        src_pr1["assignees"] = serde_json::json!(["alice", "bob"]);
        src.upsert_pr(&src_pr1).unwrap();
        src.upsert_pr(&pr_json_src("o/r", 2, "src pr2", "server"))
            .unwrap();
        src.upsert_review(&review_json("o/r", 1, "sha-a", 8.0))
            .unwrap();
        src.upsert_review(&review_json("o/r", 1, "sha-b", 6.5))
            .unwrap();
        // 目标档案已有 o/r#2，且带本地策展状态（pinned/priority/status 是本地改的）
        dst.upsert_pr(&pr_json_src("o/r", 2, "dst pr2", "github"))
            .unwrap();
        dst.local_pr_update("o/r", 2, "pinned", &serde_json::json!(1))
            .unwrap();
        dst.local_pr_update("o/r", 2, "priority", &serde_json::json!(3))
            .unwrap();
        dst.local_pr_update("o/r", 2, "status", &serde_json::json!("reviewed"))
            .unwrap();

        let keys = vec![("o/r".to_string(), 1), ("o/r".to_string(), 2)];
        let (inserted, skipped, n_reviews) =
            Db::copy_prs_to_scoped(&src, &dst, "https://target.example", &keys).unwrap();
        assert_eq!((inserted, skipped, n_reviews), (1, 1, 2));
        assert_eq!(
            dst.unpushed_reviews_for_sync("https://target.example")
                .unwrap()
                .len(),
            2
        );
        assert!(
            dst.unpushed_reviews_for_sync("https://other.example")
                .unwrap()
                .is_empty()
        );

        // 新插入行全字段带过来（含 list_prs 视图里没有的 head_sha）
        let r1 = dst.get_pr_full("o/r", 1).unwrap().unwrap();
        assert_eq!(r1["title"], "src pr1");
        assert_eq!(r1["head_sha"], "s");
        assert_eq!(r1["source"], "server");
        assert_eq!(r1["assignees"], r#"["alice","bob"]"#);
        // 目标已有行的本地策展状态不被覆盖
        let r2 = dst.get_pr_full("o/r", 2).unwrap().unwrap();
        assert_eq!(r2["pinned"], 1);
        assert_eq!(r2["priority"], 3);
        assert_eq!(r2["status"], "reviewed");
        assert_eq!(r2["title"], "dst pr2"); // 连标题都不动（整行跳过，不是补空缺）
        // 评审带全：同一 PR 两条不同 head_sha
        let rvs = dst.list_reviews_of("o/r", 1).unwrap();
        assert_eq!(rvs.len(), 2);
        assert!(
            rvs.iter()
                .any(|r| r["head_sha"] == "sha-a" && r["score"] == 8.0)
        );
        assert!(
            rvs.iter()
                .any(|r| r["head_sha"] == "sha-b" && r["score"] == 6.5)
        );

        // 重复复制幂等：PR 全部跳过，评审 upsert 同内容不翻倍
        let (inserted2, skipped2, n_reviews2) = Db::copy_prs_to(&src, &dst, &keys).unwrap();
        assert_eq!((inserted2, skipped2, n_reviews2), (0, 2, 2));
        assert_eq!(dst.list_reviews_of("o/r", 1).unwrap().len(), 2);
    }

    #[test]
    fn inbox_insert_reports_inserted_existing_and_tombstoned() {
        let db = Db::open_memory().unwrap();
        assert_eq!(
            db.insert_pr_from_inbox(&pr_json("o/r", 1, "first"))
                .unwrap(),
            InsertPrOutcome::Inserted
        );
        assert_eq!(
            db.insert_pr_from_inbox(&pr_json("o/r", 1, "overwrite"))
                .unwrap(),
            InsertPrOutcome::AlreadyExists
        );
        assert_eq!(db.get_pr_full("o/r", 1).unwrap().unwrap()["title"], "first");
        db.delete_prs(&[("o/r".to_string(), 1)]).unwrap();
        assert_eq!(
            db.insert_pr_from_inbox(&pr_json("o/r", 1, "blocked"))
                .unwrap(),
            InsertPrOutcome::Tombstoned
        );
    }

    #[test]
    fn delete_prs_removes_row_reviews_diff_and_blocks_resurrection() {
        // 删除 = 墓碑 + prs/reviews/diff_cache 一个事务清掉；
        // 防复活：删除后走墓碑守卫的插入路径（Inbox + 预评审 / 未来刷新回插）不得复活；
        // 清空墓碑后可正常回库。
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t1")).unwrap();
        db.upsert_pr(&pr_json("o/r", 2, "t2")).unwrap();
        db.upsert_review(&review_json("o/r", 1, "sha-a", 8.0))
            .unwrap();
        db.put_diff_for_head("o/r", 1, "sha-a", "diff text")
            .unwrap();
        let keys = vec![("o/r".to_string(), 1)];
        let deleted = db.delete_prs(&keys).unwrap();
        assert_eq!(deleted, 1);
        assert!(!db.pr_exists("o/r", 1).unwrap());
        assert!(db.pr_exists("o/r", 2).unwrap(), "未删除的行不受影响");
        assert_eq!(db.list_reviews_of("o/r", 1).unwrap().len(), 0, "评审随删");
        assert!(
            db.get_diff_for_head("o/r", 1, "sha-a").unwrap().is_none(),
            "diff 缓存随删"
        );
        assert!(db.is_tombstoned("o/r", 1).unwrap());
        assert!(!db.is_tombstoned("o/r", 2).unwrap());
        assert_eq!(db.tombstone_count().unwrap(), 1);

        // 模拟刷新/误加回插：守卫路径拒绝复活，普通 upsert 也先查墓碑（worker 侧模式）
        assert!(
            !db.upsert_pr_unless_tombstoned(&pr_json("o/r", 1, "resurrected"))
                .unwrap()
        );
        assert!(!db.pr_exists("o/r", 1).unwrap(), "墓碑行不得复活");
        // 幂等：重复删除不炸，墓碑不翻倍
        assert_eq!(db.delete_prs(&keys).unwrap(), 0);
        assert_eq!(db.tombstone_count().unwrap(), 1);

        // 清空删除记录后可恢复
        assert_eq!(db.clear_tombstones().unwrap(), 1);
        assert_eq!(db.tombstone_count().unwrap(), 0);
        assert!(
            db.upsert_pr_unless_tombstoned(&pr_json("o/r", 1, "back"))
                .unwrap()
        );
        assert!(db.pr_exists("o/r", 1).unwrap());
    }

    #[test]
    fn diff_cache_roundtrip() {
        let db = Db::open_memory().unwrap();
        assert!(db.get_diff("o/r", 1).unwrap().is_none());
        assert!(db.put_diff("o/r", 1, "no head").is_err());
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        db.put_diff("o/r", 1, "diff text").unwrap();
        assert_eq!(db.get_diff("o/r", 1).unwrap().as_deref(), Some("diff text"));
        db.put_diff_for_head("o/r", 1, "new-head", "v2").unwrap();
        assert!(db.get_diff("o/r", 1).unwrap().is_none());
        assert_eq!(
            db.get_diff_for_head("o/r", 1, "new-head")
                .unwrap()
                .as_deref(),
            Some("v2")
        );
        assert!(db.get_diff_for_head("o/r", 1, "s").unwrap().is_none());
    }

    #[test]
    fn ci_status_is_scoped_to_head_and_legacy_updates_capture_head() {
        let db = Db::open_memory().unwrap();
        let mut p = pr_json("o/r", 1, "t");
        p["head_sha"] = serde_json::json!("h1");
        p["ci_status"] = serde_json::json!("success");
        db.upsert_pr(&p).unwrap();
        assert_eq!(db.list_prs(&[]).unwrap()[0]["ci_status"], "success");
        assert_eq!(db.list_prs(&[]).unwrap()[0]["ci_head_sha"], "h1");

        db.conn
            .execute(
                "UPDATE prs SET head_sha='h2' WHERE repo='o/r' AND number=1",
                [],
            )
            .unwrap();
        assert!(db.list_prs(&[]).unwrap()[0]["ci_status"].is_null());
        db.conn
            .execute(
                "UPDATE prs SET ci_status='failure' WHERE repo='o/r' AND number=1",
                [],
            )
            .unwrap();
        assert_eq!(db.list_prs(&[]).unwrap()[0]["ci_status"], "failure");
        assert_eq!(db.list_prs(&[]).unwrap()[0]["ci_head_sha"], "h2");

        assert!(
            db.set_pr_ci_status(
                "o/r",
                1,
                "h1",
                Some("pending"),
                Some("2026-01-01T20:00:00+08:00"),
            )
            .unwrap()
        );
        assert!(db.list_prs(&[]).unwrap()[0]["ci_status"].is_null());
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["updated_at"],
            "2026-01-01T12:00:00Z"
        );

        p["head_sha"] = serde_json::json!("h3");
        p["ci_status"] = serde_json::json!("success");
        p["ci_head_sha"] = serde_json::json!("h1");
        db.upsert_pr(&p).unwrap();
        assert!(db.list_prs(&[]).unwrap()[0]["ci_status"].is_null());
        assert_eq!(db.list_prs(&[]).unwrap()[0]["ci_head_sha"], "h1");
    }

    fn review_json(repo: &str, n: i64, sha: &str, score: f64) -> serde_json::Value {
        serde_json::json!({
            "repo": repo, "number": n, "head_sha": sha, "score": score,
            "dimensions": "{\"correctness\":9}", "summary": "ok",
            "flagged_files": "[\"src/a.rs\"]", "reviewed_at": "2026-01-01T00:00:00",
            "high_value": 1, "oversized": 0, "files_changed": 3,
            "additions": 10, "deletions": 2, "size_label": "S",
            "comments": [{"path": "src/a.rs", "content": "越界风险", "start_line": 10,
                "end_line": 12, "category": "bug", "severity": "high"}],
        })
    }

    #[test]
    fn quality_list_uses_only_reviews_of_the_current_head() {
        let db = Db::open_memory().unwrap();
        let mut pr = pr_json("o/r", 1, "current");
        pr["head_sha"] = serde_json::json!("new-head");
        db.upsert_pr(&pr).unwrap();
        let mut old = review_json("o/r", 1, "old-head", 9.5);
        old["reviewed_at"] = serde_json::json!("2026-02-01T00:00:00Z");
        old["size_label"] = serde_json::json!("XL");
        old["additions"] = serde_json::json!(900);
        db.upsert_review(&old).unwrap();

        let row = &db.list_prs(&[]).unwrap()[0];
        assert!(row["score"].is_null());
        assert!(row["size_label"].is_null());
        assert!(row["review_head_sha"].is_null());
        assert!(row["additions"].is_null());

        let mut current = review_json("o/r", 1, "new-head", 7.0);
        current["dimensions"] = serde_json::json!({
            "readability": 7,
            "correctness_risk": 7,
            "test_coverage": 7,
            "security": 7
        });
        current["scoring_version"] = serde_json::json!(REVIEW_SCORING_VERSION);
        db.upsert_review(&current).unwrap();
        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["score"], 7.0);
        assert_eq!(row["size_label"], "S");
        assert_eq!(row["additions"], 10);
        assert_eq!(row["review_head_sha"], "new-head");

        let mut legacy = current;
        legacy["scoring_version"] = serde_json::json!("legacy-algorithm");
        legacy["score"] = serde_json::json!(9.9);
        legacy["reviewed_at"] = serde_json::json!("2026-03-01T00:00:00Z");
        db.upsert_review(&legacy).unwrap();
        let stored = db.get_review("o/r", 1).unwrap().unwrap();
        assert_eq!(stored["scoring_version"], "legacy-algorithm");
        migrate_review_scoring(&db.conn).unwrap();
        let stored = db.get_review("o/r", 1).unwrap().unwrap();
        assert_eq!(stored["scoring_version"], "legacy-algorithm");
        assert_eq!(stored["score"], 9.9);
        assert!(db.list_prs(&[]).unwrap()[0]["score"].is_null());
    }

    #[test]
    fn upsert_review_object_dimensions_survive() {
        // 本地评审产出的 dimensions/flagged_files 是 JSON 对象/数组而非字符串，
        // 落库必须序列化（此前用 as_str() 存成 NULL，本地评审的维度评分和风险文件全丢）
        let db = Db::open_memory().unwrap();
        db.upsert_review(&serde_json::json!({
            "repo": "o/r", "number": 1, "head_sha": "s1", "score": 8.2,
            "dimensions": {"readability": 8, "security": 9},
            "summary": "s", "flagged_files": [{"path": "a.rs", "issue": "x"}],
            "reviewed_at": "t",
        }))
        .unwrap();
        let r = db.get_review("o/r", 1).unwrap().unwrap();
        // get_review 返回 TEXT 原样（UI 侧 json_field 兼容字符串/内联对象两种形态），
        // 断言字符串里是序列化后的对象内容而非 NULL
        let dims = r["dimensions"].as_str().expect("dimensions 不应为 NULL");
        assert!(dims.contains("\"readability\":8"), "dims={dims}");
        let flagged = r["flagged_files"]
            .as_str()
            .expect("flagged_files 不应为 NULL");
        assert!(flagged.contains("a.rs"), "flagged={flagged}");
    }

    #[test]
    fn unpushed_reviews_roundtrip() {
        let db = Db::open_memory().unwrap();
        assert!(db.unpushed_reviews().unwrap().is_empty());
        db.upsert_review(&review_json("o/r", 1, "s1", 8.5)).unwrap();
        let rows = db.unpushed_reviews().unwrap();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r["repo"], "o/r");
        assert_eq!(r["number"], 1);
        assert_eq!(r["head_sha"], "s1");
        assert_eq!(r["score"], 8.5);
        assert_eq!(r["dimensions"], serde_json::json!({"correctness": 9}));
        assert_eq!(r["flagged_files"], serde_json::json!(["src/a.rs"]));
        assert_eq!(r["high_value"], 1);
        assert_eq!(r["oversized"], 0);
        assert_eq!(r["files_changed"], 3);
        assert_eq!(r["additions"], 10);
        assert_eq!(r["deletions"], 2);
        assert_eq!(r["size_label"], "S");
        // comments 数组落库后解析回数组
        let comments = r["comments"].as_array().unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0]["path"], "src/a.rs");
        assert_eq!(comments[0]["severity"], "high");
    }

    #[test]
    fn review_origin_and_scoring_contract_are_explicit() {
        let db = Db::open_memory().unwrap();
        let mut current = review_json("o/r", 1, "s1", 0.0);
        current["dimensions"] = serde_json::json!({
            "readability": 10,
            "correctness_risk": 10,
            "test_coverage": 10,
            "security": 10
        });
        current["high_value"] = serde_json::json!(0);
        current["reviewed_at"] = serde_json::json!("2026-01-01T20:00:00+08:00");
        db.upsert_remote_review(&current).unwrap();
        assert!(db.unpushed_reviews().unwrap().is_empty());
        let stored = db.get_review("o/r", 1).unwrap().unwrap();
        assert_eq!(stored["score"], 10.0);
        assert_eq!(stored["scoring_version"], REVIEW_SCORING_VERSION);
        assert_eq!(stored["input_hash"].as_str().unwrap().len(), 64);
        assert_eq!(stored["reviewed_at"], "2026-01-01T12:00:00Z");
        let high_value: i64 = db
            .conn
            .query_row("SELECT high_value FROM reviews", [], |r| r.get(0))
            .unwrap();
        assert_eq!(high_value, 1);

        current["summary"] = serde_json::json!("local pending");
        db.upsert_local_review(&current).unwrap();
        assert_eq!(db.unpushed_reviews().unwrap().len(), 1);
        current["summary"] = serde_json::json!("remote echo");
        db.upsert_remote_review(&current).unwrap();
        assert_eq!(db.unpushed_reviews().unwrap().len(), 1);
        assert_eq!(
            db.get_review("o/r", 1).unwrap().unwrap()["summary"],
            "local pending"
        );
        db.mark_reviews_pushed(&[("o/r".to_string(), 1, "s1".to_string())])
            .unwrap();
        db.upsert_remote_review(&current).unwrap();
        assert!(db.unpushed_reviews().unwrap().is_empty());
        assert_eq!(
            db.get_review("o/r", 1).unwrap().unwrap()["summary"],
            "remote echo"
        );

        let legacy = review_json("o/r", 2, "s2", 1.0);
        db.upsert_remote_review(&legacy).unwrap();
        let stored = db.get_review("o/r", 2).unwrap().unwrap();
        assert_eq!(stored["scoring_version"], LEGACY_SCORING_VERSION);
        assert_eq!(stored["score"], 1.0);
        assert_eq!(stored["input_hash"].as_str().unwrap().len(), 64);
    }

    #[test]
    fn get_review_comments_roundtrip() {
        let db = Db::open_memory().unwrap();
        // 无评论（键缺失）→ NULL → 读出 null
        let mut bare = review_json("o/r", 1, "s1", 8.5);
        bare.as_object_mut().unwrap().remove("comments");
        db.upsert_review(&bare).unwrap();
        let r = db.get_review("o/r", 1).unwrap().unwrap();
        assert!(r["comments"].is_null());

        // 数组 → 序列化落库 → 解析回数组
        db.upsert_review(&review_json("o/r", 2, "s2", 7.0)).unwrap();
        let r = db.get_review("o/r", 2).unwrap().unwrap();
        let comments = r["comments"].as_array().unwrap();
        assert_eq!(comments[0]["content"], "越界风险");

        // 字符串透传（本身是 JSON 数组字符串）→ 解析回数组
        let mut s = review_json("o/r", 3, "s3", 6.0);
        s["comments"] = serde_json::json!("[{\"path\":\"x.rs\",\"severity\":\"low\"}]");
        db.upsert_review(&s).unwrap();
        let r = db.get_review("o/r", 3).unwrap().unwrap();
        assert_eq!(r["comments"][0]["path"], "x.rs");

        // 字符串透传但不是合法 JSON → 解析失败给 null
        let mut bad = review_json("o/r", 4, "s4", 5.0);
        bad["comments"] = serde_json::json!("自由文本评论");
        db.upsert_review(&bad).unwrap();
        let r = db.get_review("o/r", 4).unwrap().unwrap();
        assert!(r["comments"].is_null());
        assert_eq!(r["comments_raw"], "自由文本评论");

        // 未评审过的 PR → None
        assert!(db.get_review("o/r", 99).unwrap().is_none());
    }

    #[test]
    fn migrate_adds_comments_column_to_old_db() {
        // 模拟老库：reviews 表无 comments 列 → Db::open 迁移后可用
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-mig-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE reviews (
                    repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL,
                    score REAL, dimensions TEXT, summary TEXT, flagged_files TEXT,
                    reviewed_at TEXT, high_value INTEGER NOT NULL DEFAULT 0,
                    oversized INTEGER NOT NULL DEFAULT 0, files_changed INTEGER,
                    additions INTEGER, deletions INTEGER, size_label TEXT,
                    pushed INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (repo, number, head_sha)
                );
                PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.upsert_review(&review_json("o/r", 1, "s1", 8.5)).unwrap();
        let r = db.get_review("o/r", 1).unwrap().unwrap();
        assert_eq!(r["comments"].as_array().unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_reviews_pushed_then_upsert_resets() {
        let db = Db::open_memory().unwrap();
        db.upsert_review(&review_json("o/r", 1, "s1", 8.5)).unwrap();
        db.upsert_review(&review_json("o/r", 2, "s2", 7.0)).unwrap();
        db.mark_reviews_pushed(&[("o/r".to_string(), 1, "s1".to_string())])
            .unwrap();
        let rows = db.unpushed_reviews().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["number"], 2);
        // 已推送的报告再次被 upsert（本地重新评审）→ pushed 重置为 0
        db.upsert_review(&review_json("o/r", 1, "s1", 9.0)).unwrap();
        let rows = db.unpushed_reviews().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r["number"] == 1 && r["score"] == 9.0));
    }

    #[test]
    fn fill_pr_meta_only_fills_empty_fields() {
        let db = Db::open_memory().unwrap();
        // Inbox 入库的残缺行：author/head_sha 为空
        db.upsert_pr(&serde_json::json!({
            "repo": "o/r", "number": 1, "title": "t", "author": "", "url": "u1",
            "head_sha": "", "status": "pending", "updated_at": "t", "source": "inbox",
        }))
        .unwrap();
        assert!(
            db.fill_pr_meta_if_empty("o/r", 1, "alice", "u2", "sha1", "t2")
                .unwrap()
        );
        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["author"], "alice"); // 空字段被补齐
        assert_eq!(row["url"], "u1"); // 已有值不动
        assert_eq!(row["title"], "t");
        // head_sha 不在 list_prs 的选择列里，直接查表验证
        let sha: String = db
            .conn
            .query_row(
                "SELECT head_sha FROM prs WHERE repo='o/r' AND number=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sha, "sha1");
        // 再补一次：全部已有值 → 什么都不变
        assert!(
            db.fill_pr_meta_if_empty("o/r", 1, "bob", "u3", "sha2", "t3")
                .unwrap()
        );
        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["author"], "alice");
        let sha: String = db
            .conn
            .query_row(
                "SELECT head_sha FROM prs WHERE repo='o/r' AND number=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sha, "sha1");
        // 不存在的行：false
        assert!(
            !db.fill_pr_meta_if_empty("o/r", 99, "x", "u", "s", "t")
                .unwrap()
        );
    }

    #[test]
    fn now_is_utc_rfc3339() {
        // 与 GitHub meta 的 RFC3339（带 Z）同一格式，字典序可直接当时间序
        let ts = now();
        assert!(ts.ends_with('Z'), "ts={ts}");
        assert!(chrono::DateTime::parse_from_rfc3339(&ts).is_ok());
    }

    #[test]
    fn upsert_review_keeps_old_comments_when_new_is_null() {
        // 重复评审时 OCR 失败 → 新行 comments=NULL → 不清空已有行级评论
        let db = Db::open_memory().unwrap();
        db.upsert_review(&review_json("o/r", 1, "s1", 8.5)).unwrap();
        let mut bare = review_json("o/r", 1, "s1", 9.0);
        bare.as_object_mut().unwrap().remove("comments");
        db.upsert_review(&bare).unwrap();
        let r = db.get_review("o/r", 1).unwrap().unwrap();
        let comments = r["comments"]
            .as_array()
            .expect("旧 comments 不应被 NULL 覆盖");
        assert_eq!(comments[0]["path"], "src/a.rs");
        assert_eq!(r["score"], 9.0); // 其余字段正常被新评审覆盖
    }

    #[test]
    fn local_pr_update_rolls_back_on_outbox_failure() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        // 拆掉 outbox 表让 INSERT 失败 → 事务整体回滚，prs.status 不变
        db.conn.execute_batch("DROP TABLE outbox").unwrap();
        assert!(
            db.local_pr_update("o/r", 1, "status", &serde_json::json!("reviewed"))
                .is_err()
        );
        let rows = db.list_prs(&[]).unwrap();
        assert_eq!(rows[0]["status"], "pending");
        // 未知字段：动库前拒绝
        assert!(
            db.local_pr_update("o/r", 1, "bogus", &serde_json::json!(1))
                .is_err()
        );
        assert_eq!(db.list_prs(&[]).unwrap()[0]["status"], "pending");
    }

    #[test]
    fn outbox_drain_skips_corrupt_payload() {
        let db = Db::open_memory().unwrap();
        db.local_pr_update("o/r", 1, "pinned", &serde_json::json!(1))
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO outbox(kind, payload, created_at) VALUES ('pr', '{bad', 't')",
                [],
            )
            .unwrap();
        db.local_pr_update("o/r", 2, "priority", &serde_json::json!(2))
            .unwrap();
        let items = db.outbox_drain().unwrap();
        // 损坏条目跳过，好条目保留（含顺序）
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1["pinned"], 1);
        assert_eq!(items[1].1["priority"], 2);
    }

    #[test]
    fn existing_pr_keys_batch() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        db.upsert_pr(&pr_json("o/r", 3, "t")).unwrap();
        let keys = vec![
            ("o/r".to_string(), 1),
            ("o/r".to_string(), 2),
            ("o/r".to_string(), 3),
            ("x/y".to_string(), 1),
        ];
        let got = db.existing_pr_keys(&keys).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got.contains(&("o/r".to_string(), 1)));
        assert!(got.contains(&("o/r".to_string(), 3)));
        // 空输入 / 超出一批的分块
        assert!(db.existing_pr_keys(&[]).unwrap().is_empty());
        let many: Vec<(String, i64)> = (0..900).map(|i| ("o/r".to_string(), i)).collect();
        let got = db.existing_pr_keys(&many).unwrap();
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn legacy_deep_tables_are_preserved_but_not_created_for_new_databases() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-legacy-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE deep_reviews (
                    repo TEXT NOT NULL,
                    number INTEGER NOT NULL,
                    head_sha TEXT NOT NULL,
                    base_sha TEXT NOT NULL,
                    title TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    body TEXT NOT NULL DEFAULT '',
                    diff TEXT NOT NULL DEFAULT '',
                    qa_json TEXT NOT NULL DEFAULT '[]',
                    agent_session_id TEXT,
                    agent_session_cwd TEXT,
                    PRIMARY KEY (repo, number, head_sha)
                );
                CREATE TABLE deep_findings (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    repo TEXT NOT NULL,
                    number INTEGER NOT NULL,
                    head_sha TEXT NOT NULL,
                    fingerprint TEXT NOT NULL,
                    ordinal INTEGER NOT NULL,
                    finding_json TEXT NOT NULL,
                    suggested_text TEXT NOT NULL,
                    draft_text TEXT NOT NULL,
                    discarded INTEGER NOT NULL DEFAULT 0,
                    qa_json TEXT NOT NULL DEFAULT '[]',
                    revision INTEGER NOT NULL DEFAULT 0,
                    updated_at TEXT NOT NULL,
                    UNIQUE (repo, number, head_sha, fingerprint)
                );
                INSERT INTO deep_reviews(repo, number, head_sha, base_sha, title, created_at)
                VALUES ('o/r', 7, 'h1', 'base', 'legacy workspace', '2026-01-01T00:00:00Z');
                PRAGMA user_version = 7;
                "#,
            )
            .unwrap();
        }

        validate_database(&path).unwrap();
        let db = Db::open(&path).unwrap();
        let version: i32 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let title: String = db
            .conn
            .query_row("SELECT title FROM deep_reviews", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "legacy workspace");
        let legacy_tables: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type='table' AND name IN ('deep_reviews', 'deep_findings')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy_tables, 2);
        drop(db);

        let memory = Db::open_memory().unwrap();
        let new_tables: i64 = memory
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type='table' AND name IN ('deep_reviews', 'deep_findings')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_tables, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const LEGACY_AGENT_SCHEMA: &str = r#"
        CREATE TABLE agent_reviews (
            repo TEXT NOT NULL, number INTEGER NOT NULL,
            session_id TEXT, workspace TEXT,
            requested_base_sha TEXT, requested_head_sha TEXT,
            reviewed_base_sha TEXT, reviewed_head_sha TEXT,
            active_run_id INTEGER, status TEXT, verdict TEXT, summary TEXT, validation TEXT,
            last_ci_status TEXT, acknowledged_at TEXT, error TEXT,
            created_at TEXT, updated_at TEXT,
            PRIMARY KEY (repo, number)
        );
        CREATE TABLE agent_review_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            repo TEXT NOT NULL, number INTEGER NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL,
            base_sha TEXT, head_sha TEXT NOT NULL, parent_head_sha TEXT,
            session_id TEXT, workspace TEXT, scope_complete INTEGER,
            report_json TEXT, error TEXT, created_at TEXT, started_at TEXT, finished_at TEXT
        );
        CREATE TABLE agent_findings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            repo TEXT NOT NULL, number INTEGER NOT NULL, fingerprint TEXT NOT NULL,
            severity TEXT, category TEXT, path TEXT, start_line INTEGER, end_line INTEGER,
            title TEXT, evidence TEXT, suggestion TEXT, status TEXT, human_status TEXT,
            first_head_sha TEXT, last_head_sha TEXT, resolution_note TEXT, updated_at TEXT,
            UNIQUE (repo, number, fingerprint)
        );
        CREATE TABLE agent_decisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            repo TEXT NOT NULL, number INTEGER NOT NULL, run_id INTEGER,
            kind TEXT, title TEXT, context TEXT, options_json TEXT,
            review_event TEXT, merge_method TEXT, status TEXT, answer TEXT, result TEXT,
            created_at TEXT, resolved_at TEXT
        );
    "#;

    fn create_legacy_agent_db(path: &std::path::Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(MIGRATE_V2).unwrap();
        conn.execute_batch(LEGACY_AGENT_SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO agent_review_runs(
                id, repo, number, kind, status, head_sha, created_at)
             VALUES
                (1, 'o/r', 1, 'initial', 'running', 'h1', '2026-01-01T00:00:00Z'),
                (2, 'o/r', 2, 'initial', 'completed', 'h2', '2026-01-01T00:00:00Z');
             INSERT INTO agent_decisions(id, repo, number, run_id, kind, status)
             VALUES
                (1, 'o/r', 1, 1, 'clarification', 'open'),
                (2, 'o/r', 2, 2, 'clarification', 'answered');
             INSERT INTO agent_reviews(repo, number, active_run_id, status, updated_at)
             VALUES
                ('o/r', 1, 1, 'running', '2026-01-01T00:00:00Z'),
                ('o/r', 2, NULL, 'completed', '2026-01-01T00:00:00Z');
             INSERT INTO agent_findings(repo, number, fingerprint)
             VALUES ('o/r', 1, 'legacy-finding');
             PRAGMA user_version = 11;",
        )
        .unwrap();
    }

    #[test]
    fn legacy_agent_tables_freeze_active_work_without_losing_history() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-legacy-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        create_legacy_agent_db(&path);
        validate_database(&path).unwrap();

        let db = Db::open(&path).unwrap();
        assert_eq!(
            db.conn
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
        let run = |db: &Db, id: i64| {
            db.conn
                .query_row(
                    "SELECT status, finished_at FROM agent_review_runs WHERE id=?1",
                    params![id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .unwrap()
        };
        assert_eq!(run(&db, 1).0, "superseded");
        assert!(run(&db, 1).1.is_some());
        assert_eq!(run(&db, 2).0, "completed");
        let decision = db
            .conn
            .query_row(
                "SELECT status, resolved_at FROM agent_decisions WHERE id=1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .unwrap();
        assert_eq!(decision.0, "superseded");
        assert!(decision.1.is_some());
        let review = db
            .conn
            .query_row(
                "SELECT active_run_id, status, updated_at FROM agent_reviews WHERE repo='o/r' AND number=1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(review.0, None);
        assert_eq!(review.1, "superseded");
        let finding_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_findings", [], |row| row.get(0))
            .unwrap();
        assert_eq!(finding_count, 1);
        let frozen_timestamps = (run(&db, 1).1, decision.1, review.2);
        drop(db);

        let reopened = Db::open(&path).unwrap();
        assert_eq!(
            (
                run(&reopened, 1).1,
                {
                    reopened
                        .conn
                        .query_row(
                            "SELECT resolved_at FROM agent_decisions WHERE id=1",
                            [],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .unwrap()
                },
                {
                    reopened
                        .conn
                        .query_row(
                            "SELECT updated_at FROM agent_reviews WHERE repo='o/r' AND number=1",
                            [],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .unwrap()
                }
            ),
            frozen_timestamps
        );
        drop(reopened);

        let memory = Db::open_memory().unwrap();
        for table in [
            "agent_reviews",
            "agent_review_runs",
            "agent_findings",
            "agent_decisions",
        ] {
            assert!(!table_exists(&memory.conn, table).unwrap(), "{table}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_and_delete_work_with_and_without_legacy_agent_tables() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-db-legacy-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old_path = dir.join("old.db");
        let other_old_path = dir.join("other-old.db");
        create_legacy_agent_db(&old_path);
        create_legacy_agent_db(&other_old_path);
        let old = Db::open(&old_path).unwrap();
        old.upsert_pr(&pr_json("o/r", 1, "legacy")).unwrap();
        old.upsert_review(&review_json("o/r", 1, "h1", 8.0))
            .unwrap();
        let new = Db::open_memory().unwrap();
        let keys = [("o/r".to_string(), 1)];

        assert_eq!(Db::copy_prs_to(&old, &new, &keys).unwrap(), (1, 0, 1));
        assert_eq!(new.list_reviews_of("o/r", 1).unwrap().len(), 1);
        let other_old = Db::open(&other_old_path).unwrap();
        assert_eq!(Db::copy_prs_to(&new, &other_old, &keys).unwrap(), (1, 0, 1));
        assert_eq!(other_old.list_reviews_of("o/r", 1).unwrap().len(), 1);

        assert_eq!(new.delete_prs(&keys).unwrap(), 1);
        assert_eq!(old.delete_prs(&keys).unwrap(), 1);
        for table in [
            "agent_reviews",
            "agent_review_runs",
            "agent_findings",
            "agent_decisions",
        ] {
            let remaining: i64 = old
                .conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE repo='o/r' AND number=1"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0, "{table}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn importance_conditional_write_rejects_stale_input_and_model() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr_json("o/r", 1, "t")).unwrap();
        let mut current = importance_fixture();
        current.input_hash = "new-input".into();
        current.method = "llm:new-model".into();
        current.score = 8.8;
        db.set_importance("o/r", 1, &current, "2026-01-01T00:00:00Z")
            .unwrap();

        let mut stale = importance_fixture();
        stale.input_hash = "old-input".into();
        stale.method = "llm:old-model".into();
        stale.score = 1.0;
        assert!(
            !db.set_importance_if_current(
                "o/r",
                1,
                &stale,
                "2026-01-02T00:00:00Z",
                Some("old-input"),
                Some("rules"),
            )
            .unwrap()
        );
        assert_eq!(db.list_prs(&[]).unwrap()[0]["importance_score"], 8.8);
        assert_eq!(
            db.list_prs(&[]).unwrap()[0]["importance_method"],
            "llm:new-model"
        );

        stale.input_hash = "new-input".into();
        stale.method = "llm:another-model".into();
        assert!(
            !db.set_importance_if_current(
                "o/r",
                1,
                &stale,
                "2026-01-02T00:00:00Z",
                Some("new-input"),
                Some("llm:old-model"),
            )
            .unwrap()
        );
        assert_eq!(db.list_prs(&[]).unwrap()[0]["importance_score"], 8.8);
    }

    #[test]
    fn scoped_review_push_confirmation_does_not_mark_new_revision() {
        let db = Db::open_memory().unwrap();
        let review = serde_json::json!({
            "repo": "o/r", "number": 1, "head_sha": "h1", "summary": "snapshot",
            "reviewed_at": "2026-01-01T00:00:00Z"
        });
        db.upsert_local_review_scoped("https://a.example", 2, &review)
            .unwrap();
        let mut other_generation = review.clone();
        other_generation["head_sha"] = serde_json::json!("h2");
        db.upsert_local_review_scoped("https://a.example", 3, &other_generation)
            .unwrap();
        let pending = db.unpushed_reviews_scoped("https://a.example", 2).unwrap();
        assert_eq!(pending.len(), 1);
        let input_hash = pending[0]["input_hash"].as_str().unwrap().to_string();

        let mut newer = review.clone();
        newer["summary"] = serde_json::json!("new local revision");
        newer["reviewed_at"] = serde_json::json!("2026-01-02T00:00:00Z");
        db.upsert_local_review_scoped("https://a.example", 2, &newer)
            .unwrap();
        db.mark_reviews_pushed_scoped(
            "https://a.example",
            2,
            &[(
                "o/r".into(),
                1,
                "h1".into(),
                input_hash,
                "2026-01-01T00:00:00Z".into(),
                Some("snapshot".into()),
            )],
        )
        .unwrap();
        let pending = db.unpushed_reviews_scoped("https://a.example", 2).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["summary"], "new local revision");
        assert_eq!(
            db.unpushed_reviews_scoped("https://a.example", 3)
                .unwrap()
                .len(),
            1
        );
        assert!(db.unpushed_reviews().unwrap().is_empty());
    }

    #[test]
    fn pending_outbox_replay_restores_local_fields_after_remote_snapshot() {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&serde_json::json!({
            "repo": "o/r", "number": 1, "priority": 9, "pinned": 0, "status": "reviewed"
        }))
        .unwrap();
        let outbox = vec![
            (
                1,
                serde_json::json!({"repo": "o/r", "number": 1, "priority": 2, "pinned": 1}),
            ),
            (
                2,
                serde_json::json!({"repo": "o/r", "number": 1, "status": "pending"}),
            ),
        ];
        db.reapply_pending_pr_updates(&outbox).unwrap();
        let row = &db.list_prs(&[]).unwrap()[0];
        assert_eq!(row["priority"], 2);
        assert_eq!(row["pinned"], 1);
        assert_eq!(row["status"], "pending");
    }
}
