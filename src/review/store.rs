//! v13 动态评审持久化：运行、角色结果、讨论消息与兼容投影。

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::db::{Db, now};
use crate::review::discussion::{DiscussionReply, DiscussionThread};
use crate::review::hunks::HunkSet;
use crate::review::legacy::report_to_legacy_json;
use crate::review::report::{ReviewReport, ReviewStatus};
use crate::review::snapshot::ReviewSnapshot;

pub(crate) const SCHEMA_V13: &str = r#"
CREATE TABLE IF NOT EXISTS review_runs (
    id TEXT PRIMARY KEY,
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    head_sha TEXT NOT NULL DEFAULT '',
    base_sha TEXT NOT NULL DEFAULT '',
    snapshot_id TEXT NOT NULL DEFAULT '',
    diff_hash TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    phase TEXT NOT NULL,
    agent_id TEXT,
    instructions TEXT NOT NULL DEFAULT '',
    snapshot_json TEXT,
    plan_json TEXT,
    report_json TEXT,
    discussion_json TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS review_runs_pr ON review_runs(repo, number, created_at DESC, id);
CREATE INDEX IF NOT EXISTS review_runs_head ON review_runs(repo, number, head_sha, status);
CREATE TABLE IF NOT EXISTS review_role_results (
    run_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    role TEXT NOT NULL,
    focus TEXT NOT NULL DEFAULT '',
    wave INTEGER NOT NULL DEFAULT 1,
    hunk_ids_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    result_json TEXT NOT NULL,
    error TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT,
    PRIMARY KEY(run_id, agent_id)
);
CREATE INDEX IF NOT EXISTS review_role_results_run ON review_role_results(run_id, wave, agent_id);
CREATE TABLE IF NOT EXISTS review_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT,
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    client_id TEXT,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    anchor_json TEXT,
    status TEXT NOT NULL,
    draft_json TEXT,
    response_json TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(repo, number, client_id)
);
CREATE INDEX IF NOT EXISTS review_messages_run ON review_messages(run_id, id);
CREATE INDEX IF NOT EXISTS review_messages_pr ON review_messages(repo, number, id);
"#;

static RUN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn new_run_id() -> String {
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let sequence = RUN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("review-{nanos}-{sequence}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAnchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
}

impl ReviewAnchor {
    pub fn is_empty(&self) -> bool {
        self.finding_id.is_none() && self.hunk_id.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewInteraction {
    pub repo: String,
    pub number: i64,
    pub client_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub anchor: ReviewAnchor,
    #[serde(default)]
    pub retry: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewRunRecord {
    pub id: String,
    pub repo: String,
    pub number: i64,
    pub head_sha: String,
    pub base_sha: String,
    pub snapshot_id: String,
    pub diff_hash: String,
    pub status: String,
    pub phase: String,
    pub agent_id: Option<String>,
    pub instructions: String,
    #[serde(skip)]
    pub snapshot: Option<ReviewSnapshot>,
    #[serde(skip)]
    pub plan: Option<Value>,
    #[serde(skip)]
    pub report: Option<ReviewReport>,
    #[serde(skip)]
    pub discussion: Option<DiscussionThread>,
    pub error: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRunSummary {
    pub id: String,
    pub repo: String,
    pub number: i64,
    pub head_sha: String,
    pub base_sha: String,
    pub snapshot_id: String,
    pub diff_hash: String,
    pub status: String,
    pub phase: String,
    pub agent_id: Option<String>,
    pub instructions: String,
    pub error: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

impl From<&ReviewRunRecord> for ReviewRunSummary {
    fn from(run: &ReviewRunRecord) -> Self {
        Self {
            id: run.id.clone(),
            repo: run.repo.clone(),
            number: run.number,
            head_sha: run.head_sha.clone(),
            base_sha: run.base_sha.clone(),
            snapshot_id: run.snapshot_id.clone(),
            diff_hash: run.diff_hash.clone(),
            status: run.status.clone(),
            phase: run.phase.clone(),
            agent_id: run.agent_id.clone(),
            instructions: run.instructions.clone(),
            error: run.error.clone(),
            created_at: run.created_at.clone(),
            started_at: run.started_at.clone(),
            finished_at: run.finished_at.clone(),
            updated_at: run.updated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewRoleResult {
    pub run_id: String,
    pub agent_id: String,
    pub role: String,
    pub focus: String,
    pub wave: i64,
    pub hunk_ids: Vec<String>,
    pub status: String,
    pub summary: String,
    pub result: Value,
    pub error: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewMessage {
    pub id: i64,
    pub run_id: Option<String>,
    pub repo: String,
    pub number: i64,
    pub client_id: Option<String>,
    pub role: String,
    pub content: String,
    pub anchor: Option<ReviewAnchor>,
    pub status: String,
    pub draft: Option<Value>,
    pub response: Option<Value>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ReviewMessage {
    pub fn interaction(&self) -> Option<ReviewInteraction> {
        let request = self.draft.as_ref()?.get("request")?.clone();
        serde_json::from_value(request).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewBundle {
    pub run: Option<ReviewRunSummary>,
    pub report: Option<ReviewReport>,
    pub activity: Vec<ReviewRoleResult>,
    pub messages: Vec<ReviewMessage>,
    pub stale: bool,
    pub read_only: bool,
}

#[derive(Debug)]
pub struct ReviewProjection {
    pub bundle: ReviewBundle,
    pub report_run_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionAction {
    StartReview,
    Discussion,
    None,
}

#[derive(Debug)]
pub struct InteractionPreparation {
    pub message: ReviewMessage,
    pub run: Option<ReviewRunRecord>,
    pub action: InteractionAction,
    pub idempotent: bool,
}

#[derive(Debug)]
pub struct InteractionConflict(pub String);

impl std::fmt::Display for InteractionConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InteractionConflict {}

pub fn diff_hash(diff: &str) -> String {
    format!("{:x}", Sha256::digest(diff.as_bytes()))
}

pub fn create_run(
    db: &Db,
    repo: &str,
    number: i64,
    requested_head: &str,
    instructions: &str,
) -> Result<ReviewRunRecord> {
    let id = new_run_id();
    let ts = now();
    db.conn.execute(
        "INSERT INTO review_runs(id, repo, number, head_sha, status, phase, instructions, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'queued', 'queued', ?5, ?6, ?6)",
        params![id, repo, number, requested_head, instructions, ts],
    )?;
    load_run(db, &id)?.context("新建 review run 读取失败")
}

pub fn attach_snapshot(db: &Db, run_id: &str, snapshot: &ReviewSnapshot) -> Result<()> {
    snapshot.validate_frozen()?;
    let changed = db.conn.execute(
        "UPDATE review_runs SET head_sha=?2, base_sha=?3, snapshot_id=?4, diff_hash=?5,
            snapshot_json=?6, status='running', phase='planning', agent_id='coordinator',
            started_at=COALESCE(started_at, ?7), updated_at=?7, error=NULL
         WHERE id=?1 AND status IN ('queued','running')",
        params![
            run_id,
            snapshot.head_sha,
            snapshot.base_sha,
            snapshot.id,
            diff_hash(&snapshot.diff),
            serde_json::to_string(snapshot)?,
            now(),
        ],
    )?;
    anyhow::ensure!(changed == 1, "review run {run_id} 已结束或不存在");
    Ok(())
}

pub fn update_phase(db: &Db, run_id: &str, phase: &str, agent_id: Option<&str>) -> Result<()> {
    db.conn.execute(
        "UPDATE review_runs SET phase=?2, agent_id=?3, updated_at=?4 WHERE id=?1 AND status='running'",
        params![run_id, phase, agent_id, now()],
    )?;
    Ok(())
}

pub fn complete_run(
    db: &Db,
    run_id: &str,
    snapshot: &ReviewSnapshot,
    report: &ReviewReport,
    endpoint: &str,
    generation: i64,
) -> Result<()> {
    anyhow::ensure!(snapshot.id == report.snapshot_id, "报告 snapshot_id 不匹配");
    anyhow::ensure!(snapshot.head_sha == report.head_sha, "报告 head_sha 不匹配");
    let tx = db.conn.unchecked_transaction()?;
    let status = if report.status == ReviewStatus::Complete {
        "complete"
    } else {
        "partial"
    };
    let ts = now();
    let changed = tx.execute(
        "UPDATE review_runs SET status=?2, phase='complete', agent_id=NULL, plan_json=?3,
            report_json=?4, finished_at=?5, updated_at=?5, error=NULL
         WHERE id=?1 AND head_sha=?6 AND status='running'",
        params![
            run_id,
            status,
            serde_json::to_string(&report.orchestration)?,
            serde_json::to_string(report)?,
            ts,
            snapshot.head_sha,
        ],
    )?;
    anyhow::ensure!(changed == 1, "review run {run_id} head 或运行状态已变化");
    tx.execute(
        "DELETE FROM review_role_results WHERE run_id=?1",
        params![run_id],
    )?;
    for agent in &report.orchestration.agents {
        let status = serde_json::to_value(agent.status)?
            .as_str()
            .unwrap_or("failed")
            .to_string();
        tx.execute(
            "INSERT INTO review_role_results(run_id, agent_id, role, focus, wave, hunk_ids_json,
                status, summary, result_json, error, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                run_id,
                agent.id,
                agent.role,
                agent.focus,
                agent.round as i64,
                serde_json::to_string(&agent.hunk_ids)?,
                status,
                agent.summary,
                serde_json::to_string(agent)?,
                agent.error,
                ts,
                ts,
            ],
        )?;
    }
    let legacy = report_to_legacy_json(report, snapshot, &snapshot.language);
    db.upsert_local_review_scoped(endpoint, generation, &legacy)?;
    tx.commit()?;
    Ok(())
}

pub fn fail_run(db: &Db, run_id: &str, error: &str) -> Result<()> {
    db.conn.execute(
        "UPDATE review_runs SET status='failed', phase='failed', agent_id=NULL, error=?2,
            finished_at=COALESCE(finished_at, ?3), updated_at=?3
         WHERE id=?1 AND status IN ('queued','running')",
        params![run_id, error, now()],
    )?;
    Ok(())
}

pub fn interrupt_active_runs(db: &Db, reason: &str) -> Result<()> {
    let ts = now();
    let tx = db.conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE review_runs SET status='failed', phase='interrupted', agent_id=NULL, error=?1,
            finished_at=COALESCE(finished_at, ?2), updated_at=?2
         WHERE status IN ('queued','running')",
        params![reason, ts],
    )?;
    tx.execute(
        "UPDATE review_messages SET status='draft', error=?1, updated_at=?2 WHERE status IN ('queued','running')",
        params![reason, ts],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn load_run(db: &Db, run_id: &str) -> Result<Option<ReviewRunRecord>> {
    db.conn
        .query_row(
            "SELECT id, repo, number, head_sha, base_sha, snapshot_id, diff_hash, status, phase,
                agent_id, instructions, snapshot_json, plan_json, report_json, discussion_json,
                error, created_at, started_at, finished_at, updated_at
             FROM review_runs WHERE id=?1",
            params![run_id],
            run_from_row,
        )
        .optional()
        .map_err(Into::into)
}

pub fn latest_run(db: &Db, repo: &str, number: i64) -> Result<Option<ReviewRunRecord>> {
    db.conn
        .query_row(
            "SELECT id, repo, number, head_sha, base_sha, snapshot_id, diff_hash, status, phase,
                agent_id, instructions, snapshot_json, plan_json, report_json, discussion_json,
                error, created_at, started_at, finished_at, updated_at
             FROM review_runs WHERE repo=?1 AND number=?2
             ORDER BY created_at DESC, id DESC LIMIT 1",
            params![repo, number],
            run_from_row,
        )
        .optional()
        .map_err(Into::into)
}

pub fn latest_run_for_head(
    db: &Db,
    repo: &str,
    number: i64,
    head_sha: &str,
) -> Result<Option<ReviewRunRecord>> {
    if head_sha.is_empty() {
        let run = latest_run(db, repo, number)?;
        return Ok(match run {
            Some(run)
                if matches!(run.status.as_str(), "queued" | "running")
                    || (matches!(run.status.as_str(), "complete" | "partial")
                        && run.report.is_some()) =>
            {
                Some(run)
            }
            Some(_) => latest_report_run(db, repo, number)?,
            None => None,
        });
    }
    db.conn
        .query_row(
            "SELECT id, repo, number, head_sha, base_sha, snapshot_id, diff_hash, status, phase,
                agent_id, instructions, snapshot_json, plan_json, report_json, discussion_json,
                error, created_at, started_at, finished_at, updated_at
             FROM review_runs WHERE repo=?1 AND number=?2 AND head_sha=?3
                AND (status IN ('queued','running')
                    OR (status IN ('complete','partial') AND report_json IS NOT NULL))
             ORDER BY created_at DESC, id DESC LIMIT 1",
            params![repo, number, head_sha],
            run_from_row,
        )
        .optional()
        .map_err(Into::into)
}

pub fn latest_report_run(db: &Db, repo: &str, number: i64) -> Result<Option<ReviewRunRecord>> {
    db.conn
        .query_row(
            "SELECT id, repo, number, head_sha, base_sha, snapshot_id, diff_hash, status, phase,
                agent_id, instructions, snapshot_json, plan_json, report_json, discussion_json,
                error, created_at, started_at, finished_at, updated_at
             FROM review_runs WHERE repo=?1 AND number=?2
                AND status IN ('complete','partial') AND report_json IS NOT NULL
             ORDER BY created_at DESC, id DESC LIMIT 1",
            params![repo, number],
            run_from_row,
        )
        .optional()
        .map_err(Into::into)
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewRunRecord> {
    let snapshot = decode_json::<ReviewSnapshot>(row.get(11)?, "snapshot_json");
    let plan = decode_json::<Value>(row.get(12)?, "plan_json");
    let report = decode_json::<ReviewReport>(row.get(13)?, "report_json");
    let discussion = decode_json::<DiscussionThread>(row.get(14)?, "discussion_json");
    Ok(ReviewRunRecord {
        id: row.get(0)?,
        repo: row.get(1)?,
        number: row.get(2)?,
        head_sha: row.get(3)?,
        base_sha: row.get(4)?,
        snapshot_id: row.get(5)?,
        diff_hash: row.get(6)?,
        status: row.get(7)?,
        phase: row.get(8)?,
        agent_id: row.get(9)?,
        instructions: row.get(10)?,
        snapshot: snapshot.map_err(|error| json_column_error(error, 11))?,
        plan: plan.map_err(|error| json_column_error(error, 12))?,
        report: report.map_err(|error| json_column_error(error, 13))?,
        discussion: discussion.map_err(|error| json_column_error(error, 14))?,
        error: row.get(15)?,
        created_at: row.get(16)?,
        started_at: row.get(17)?,
        finished_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn decode_json<T: for<'de> Deserialize<'de>>(
    text: Option<String>,
    field: &'static str,
) -> Result<Option<T>> {
    text.map(|text| {
        serde_json::from_str(&text).with_context(|| format!("持久化 {field} 不是合法 JSON"))
    })
    .transpose()
}

fn json_column_error(error: anyhow::Error, column: usize) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            error.to_string(),
        )),
    )
}

pub fn load_activity(db: &Db, run_id: &str) -> Result<Vec<ReviewRoleResult>> {
    let mut stmt = db.conn.prepare(
        "SELECT run_id, agent_id, role, focus, wave, hunk_ids_json, status, summary,
            result_json, error, created_at, finished_at
         FROM review_role_results WHERE run_id=?1 ORDER BY wave, agent_id",
    )?;
    let rows = stmt
        .query_map(params![run_id], |row| {
            let hunk_ids = decode_json::<Vec<String>>(row.get(5)?, "hunk_ids_json")
                .map_err(|error| json_column_error(error, 5))?
                .unwrap_or_default();
            let result = decode_json::<Value>(row.get(8)?, "result_json")
                .map_err(|error| json_column_error(error, 8))?
                .unwrap_or(Value::Null);
            Ok(ReviewRoleResult {
                run_id: row.get(0)?,
                agent_id: row.get(1)?,
                role: row.get(2)?,
                focus: row.get(3)?,
                wave: row.get(4)?,
                hunk_ids,
                status: row.get(6)?,
                summary: row.get(7)?,
                result,
                error: row.get(9)?,
                created_at: row.get(10)?,
                finished_at: row.get(11)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn load_messages(db: &Db, repo: &str, number: i64) -> Result<Vec<ReviewMessage>> {
    let mut stmt = db.conn.prepare(
        "SELECT id, run_id, repo, number, client_id, role, content, anchor_json, status,
            draft_json, response_json, error, created_at, updated_at
         FROM review_messages WHERE repo=?1 AND number=?2 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![repo, number], |row| {
            Ok(ReviewMessage {
                id: row.get(0)?,
                run_id: row.get(1)?,
                repo: row.get(2)?,
                number: row.get(3)?,
                client_id: row.get(4)?,
                role: row.get(5)?,
                content: row.get(6)?,
                anchor: decode_json(row.get(7)?, "anchor_json")
                    .map_err(|error| json_column_error(error, 7))?,
                status: row.get(8)?,
                draft: decode_json(row.get(9)?, "draft_json")
                    .map_err(|error| json_column_error(error, 9))?,
                response: decode_json(row.get(10)?, "response_json")
                    .map_err(|error| json_column_error(error, 10))?,
                error: row.get(11)?,
                created_at: row.get(12)?,
                updated_at: row.get(13)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn load_review_projection(
    db: &Db,
    repo: &str,
    number: i64,
    current_head: &str,
) -> Result<ReviewProjection> {
    let run = latest_run(db, repo, number)?;
    let report_run = latest_report_run(db, repo, number)?;
    let stale = !current_head.is_empty()
        && [&run, &report_run]
            .into_iter()
            .flatten()
            .any(|run| !run.head_sha.is_empty() && run.head_sha != current_head);
    let activity_run = report_run.as_ref().or(run.as_ref());
    let activity = match activity_run {
        Some(run) => load_activity(db, &run.id)?,
        None => vec![],
    };
    let mut messages = load_messages(db, repo, number)?;
    if run.is_some() || report_run.is_some() {
        messages.retain(|message| {
            message.run_id.as_deref().is_some_and(|run_id| {
                run.as_ref().is_some_and(|run| run.id == run_id)
                    || report_run
                        .as_ref()
                        .is_some_and(|report_run| report_run.id == run_id)
            })
        });
    } else {
        messages.retain(|message| message.run_id.is_none());
    }
    let report_run_id = report_run.as_ref().map(|run| run.id.clone());
    Ok(ReviewProjection {
        bundle: ReviewBundle {
            report: report_run.as_ref().and_then(|run| run.report.clone()),
            run: run.as_ref().map(ReviewRunSummary::from),
            activity,
            messages,
            stale,
            read_only: stale,
        },
        report_run_id,
    })
}

pub fn load_bundle(db: &Db, repo: &str, number: i64, current_head: &str) -> Result<ReviewBundle> {
    Ok(load_review_projection(db, repo, number, current_head)?.bundle)
}

pub fn validate_anchor(run: &ReviewRunRecord, anchor: &ReviewAnchor) -> Result<()> {
    if anchor.is_empty() {
        return Ok(());
    }
    let report = run.report.as_ref().context("anchor 需要已完成的评审报告")?;
    let snapshot = run.snapshot.as_ref().context("anchor 缺少冻结 snapshot")?;
    if let Some(hunk_id) = &anchor.hunk_id {
        anyhow::ensure!(
            HunkSet::parse(&snapshot.diff).contains(hunk_id),
            "未知 hunk anchor: {hunk_id}"
        );
    }
    if let Some(finding_id) = &anchor.finding_id {
        let finding = report
            .findings
            .iter()
            .find(|finding| &finding.id == finding_id)
            .context("未知 finding anchor")?;
        if let Some(hunk_id) = &anchor.hunk_id {
            anyhow::ensure!(
                finding
                    .citations
                    .iter()
                    .any(|citation| &citation.hunk_id == hunk_id),
                "finding 与 hunk anchor 不匹配"
            );
        }
    }
    Ok(())
}

pub fn begin_interaction(
    db: &Db,
    interaction: &ReviewInteraction,
    current_head: &str,
) -> Result<InteractionPreparation> {
    anyhow::ensure!(
        !interaction.client_id.trim().is_empty(),
        "client_id 不能为空"
    );
    anyhow::ensure!(
        interaction.client_id.chars().count() <= 128,
        "client_id 过长"
    );
    anyhow::ensure!(interaction.text.chars().count() <= 16_000, "反馈内容过长");
    let existing = load_message_by_client(
        db,
        &interaction.repo,
        interaction.number,
        &interaction.client_id,
    )?;
    if let Some(existing) = existing {
        let existing_hash = existing
            .draft
            .as_ref()
            .and_then(|draft| draft["payload_hash"].as_str())
            .unwrap_or("");
        anyhow::ensure!(
            existing_hash == interaction_hash(interaction),
            InteractionConflict("client_id 已用于不同内容".into())
        );
        if interaction.retry && matches!(existing.status.as_str(), "failed" | "draft") {
            db.conn.execute(
                "UPDATE review_messages SET status='queued', error=NULL, updated_at=?2 WHERE id=?1",
                params![existing.id, now()],
            )?;
            let message = load_message(db, existing.id)?.context("恢复 draft 读取失败")?;
            let run = match &message.run_id {
                Some(run_id) => load_run(db, run_id)?,
                None => None,
            };
            let action = if run.as_ref().is_some_and(|run| {
                matches!(run.status.as_str(), "complete" | "partial") && run.report.is_some()
            }) {
                InteractionAction::Discussion
            } else {
                InteractionAction::StartReview
            };
            return Ok(InteractionPreparation {
                message,
                run: (action == InteractionAction::Discussion)
                    .then_some(run)
                    .flatten(),
                action,
                idempotent: false,
            });
        }
        let run = match &existing.run_id {
            Some(run_id) => load_run(db, run_id)?,
            None => None,
        };
        return Ok(InteractionPreparation {
            message: existing,
            run,
            action: InteractionAction::None,
            idempotent: true,
        });
    }

    let run = latest_run_for_head(db, &interaction.repo, interaction.number, current_head)?;
    if let Some(run) = &run {
        validate_anchor(run, &interaction.anchor)?;
    } else {
        anyhow::ensure!(interaction.anchor.is_empty(), "首次评审不能接受报告 anchor");
    }
    let ts = now();
    let draft = json!({
        "request": interaction,
        "payload_hash": interaction_hash(interaction),
    });
    db.conn.execute(
        "INSERT INTO review_messages(run_id, repo, number, client_id, role, content, anchor_json,
            status, draft_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'user', ?5, ?6, 'queued', ?7, ?8, ?8)",
        params![
            run.as_ref().map(|run| &run.id),
            interaction.repo,
            interaction.number,
            interaction.client_id,
            interaction.text,
            serde_json::to_string(&interaction.anchor)?,
            serde_json::to_string(&draft)?,
            ts,
        ],
    )?;
    let message =
        load_message(db, db.conn.last_insert_rowid())?.context("新建 interaction 读取失败")?;
    let action = if run.is_some() {
        InteractionAction::Discussion
    } else {
        InteractionAction::StartReview
    };
    Ok(InteractionPreparation {
        message,
        run,
        action,
        idempotent: false,
    })
}

fn interaction_hash(interaction: &ReviewInteraction) -> String {
    let material = json!({
        "repo": interaction.repo,
        "number": interaction.number,
        "client_id": interaction.client_id,
        "text": interaction.text,
        "anchor": interaction.anchor,
    });
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&material).unwrap_or_default())
    )
}

pub fn load_message(db: &Db, id: i64) -> Result<Option<ReviewMessage>> {
    db.conn
        .query_row(
            "SELECT id, run_id, repo, number, client_id, role, content, anchor_json, status,
                draft_json, response_json, error, created_at, updated_at
             FROM review_messages WHERE id=?1",
            params![id],
            message_from_row,
        )
        .optional()
        .map_err(Into::into)
}

fn load_message_by_client(
    db: &Db,
    repo: &str,
    number: i64,
    client_id: &str,
) -> Result<Option<ReviewMessage>> {
    db.conn
        .query_row(
            "SELECT id, run_id, repo, number, client_id, role, content, anchor_json, status,
                draft_json, response_json, error, created_at, updated_at
             FROM review_messages WHERE repo=?1 AND number=?2 AND client_id=?3",
            params![repo, number, client_id],
            message_from_row,
        )
        .optional()
        .map_err(Into::into)
}

fn message_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewMessage> {
    Ok(ReviewMessage {
        id: row.get(0)?,
        run_id: row.get(1)?,
        repo: row.get(2)?,
        number: row.get(3)?,
        client_id: row.get(4)?,
        role: row.get(5)?,
        content: row.get(6)?,
        anchor: decode_json(row.get(7)?, "anchor_json")
            .map_err(|error| json_column_error(error, 7))?,
        status: row.get(8)?,
        draft: decode_json(row.get(9)?, "draft_json")
            .map_err(|error| json_column_error(error, 9))?,
        response: decode_json(row.get(10)?, "response_json")
            .map_err(|error| json_column_error(error, 10))?,
        error: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

pub fn assign_message_run(db: &Db, message_id: i64, run_id: &str) -> Result<()> {
    db.conn.execute(
        "UPDATE review_messages SET run_id=?2, status='running', updated_at=?3 WHERE id=?1 AND status IN ('queued','draft')",
        params![message_id, run_id, now()],
    )?;
    Ok(())
}

pub fn complete_start_message(db: &Db, message_id: i64, report: &ReviewReport) -> Result<()> {
    db.conn.execute(
        "UPDATE review_messages SET status='complete', response_json=?2, error=NULL, updated_at=?3 WHERE id=?1",
        params![message_id, serde_json::to_string(report)?, now()],
    )?;
    Ok(())
}

pub fn complete_discussion(
    db: &Db,
    message_id: i64,
    thread: &DiscussionThread,
    reply: &DiscussionReply,
) -> Result<()> {
    let message = load_message(db, message_id)?.context("discussion message 不存在")?;
    let run_id = message
        .run_id
        .as_deref()
        .context("discussion 缺少 run_id")?;
    let ts = now();
    let tx = db.conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE review_runs SET discussion_json=?2, updated_at=?3
         WHERE id=?1 AND head_sha=?4",
        params![run_id, thread.to_json()?, ts, thread.snapshot.head_sha],
    )?;
    anyhow::ensure!(changed == 1, "discussion run/head 已变化");
    tx.execute(
        "UPDATE review_messages SET status='complete', response_json=?2, error=NULL, updated_at=?3 WHERE id=?1",
        params![message_id, serde_json::to_string(reply)?, ts],
    )?;
    tx.execute(
        "INSERT INTO review_messages(run_id, repo, number, client_id, role, content, anchor_json,
            status, response_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, NULL, 'assistant', ?4, NULL, 'complete', ?5, ?6, ?6)",
        params![
            run_id,
            message.repo,
            message.number,
            reply.answer,
            serde_json::to_string(reply)?,
            ts,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn fail_interaction(db: &Db, message_id: i64, error: &str) -> Result<()> {
    db.conn.execute(
        "UPDATE review_messages SET status='failed', error=?2, updated_at=?3 WHERE id=?1",
        params![message_id, error, now()],
    )?;
    Ok(())
}

fn response_turn_id(message: &ReviewMessage) -> Option<&str> {
    message.response.as_ref()?.get("turn_id")?.as_str()
}

fn same_message_identity(left: &ReviewMessage, right: &ReviewMessage) -> bool {
    if left.repo != right.repo || left.number != right.number || left.role != right.role {
        return false;
    }
    if let Some(client_id) = &left.client_id {
        return right.client_id.as_deref() == Some(client_id.as_str());
    }
    if right.client_id.is_some() || left.run_id != right.run_id {
        return false;
    }
    if let Some(turn_id) = response_turn_id(left) {
        return response_turn_id(right) == Some(turn_id);
    }
    response_turn_id(right).is_none()
        && left.content == right.content
        && left.created_at == right.created_at
}

pub fn copy_runs_to(src: &Db, dst: &Db, keys: &[(String, i64)]) -> Result<usize> {
    let mut copied = 0usize;
    for (repo, number) in keys {
        let mut stmt = src.conn.prepare(
            "SELECT id FROM review_runs WHERE repo=?1 AND number=?2 ORDER BY created_at, id",
        )?;
        let ids = stmt
            .query_map(params![repo, number], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            let Some(run) = load_run(src, &id)? else {
                continue;
            };
            let inserted = dst.conn.execute(
                "INSERT OR IGNORE INTO review_runs(id, repo, number, head_sha, base_sha, snapshot_id,
                    diff_hash, status, phase, agent_id, instructions, snapshot_json, plan_json,
                    report_json, discussion_json, error, created_at, started_at, finished_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                params![
                    run.id, run.repo, run.number, run.head_sha, run.base_sha, run.snapshot_id,
                    run.diff_hash, run.status, run.phase, run.agent_id, run.instructions,
                    run.snapshot.as_ref().map(serde_json::to_string).transpose()?,
                    run.plan.as_ref().map(serde_json::to_string).transpose()?,
                    run.report.as_ref().map(serde_json::to_string).transpose()?,
                    run.discussion.as_ref().map(DiscussionThread::to_json).transpose()?,
                    run.error, run.created_at, run.started_at, run.finished_at, run.updated_at,
                ],
            )?;
            if inserted == 0 {
                continue;
            }
            copied += 1;
            for role in load_activity(src, &id)? {
                dst.conn.execute(
                    "INSERT OR IGNORE INTO review_role_results(run_id, agent_id, role, focus, wave,
                        hunk_ids_json, status, summary, result_json, error, created_at, finished_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    params![
                        role.run_id,
                        role.agent_id,
                        role.role,
                        role.focus,
                        role.wave,
                        serde_json::to_string(&role.hunk_ids)?,
                        role.status,
                        role.summary,
                        serde_json::to_string(&role.result)?,
                        role.error,
                        role.created_at,
                        role.finished_at
                    ],
                )?;
            }
        }
        let mut existing_messages = load_messages(dst, repo, *number)?;
        for message in load_messages(src, repo, *number)? {
            if existing_messages
                .iter()
                .any(|existing| same_message_identity(&message, existing))
            {
                continue;
            }
            dst.conn.execute(
                "INSERT INTO review_messages(run_id, repo, number, client_id, role, content,
                    anchor_json, status, draft_json, response_json, error, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![
                    message.run_id,
                    message.repo,
                    message.number,
                    message.client_id,
                    message.role,
                    message.content,
                    message
                        .anchor
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    message.status,
                    message
                        .draft
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    message
                        .response
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    message.error,
                    message.created_at,
                    message.updated_at
                ],
            )?;
            let id = dst.conn.last_insert_rowid();
            existing_messages.push(ReviewMessage { id, ..message });
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::PrSnapshot;
    use crate::review::discussion::DiscussionEngine;
    use crate::review::llm::mock::{MockLlm, MockReply};
    use crate::review::orchestrator::ReviewOrchestrator;
    use crate::review::plan::ReviewBudget;
    use std::sync::Arc;

    fn snapshot(head: &str) -> ReviewSnapshot {
        ReviewSnapshot::freeze(
            PrSnapshot {
                repo: "o/r".into(),
                number: 7,
                meta: json!({"title": "title", "body": "body"}),
                base_sha: "base".into(),
                head_sha: head.into(),
                diff: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1 @@\n+value\n"
                    .into(),
                captured_at: "2026-01-01T00:00:00Z".into(),
            },
            Some("focus on correctness"),
            "zh",
        )
        .unwrap()
    }

    async fn report(snapshot: &ReviewSnapshot) -> ReviewReport {
        let mock = MockLlm::new([
            MockReply::json(json!({
                "summary": "small",
                "assignments": [{"role": "generalist", "hunk_ids": ["h0001"]}],
            })),
            MockReply::json(json!({
                "summary": "one finding",
                "change_guide": [{"title": "change", "detail": "adds value", "citations": []}],
                "findings": [{
                    "severity": "high", "title": "guard value", "detail": "missing guard",
                    "suggestion": "add guard",
                    "citations": [{"hunk_id": "h0001", "start_line": 1}],
                }],
                "verdict": "needs_changes",
                "dimensions": {
                    "readability": 8, "correctness_risk": 5,
                    "test_coverage": 6, "security": 8,
                },
            })),
        ]);
        ReviewOrchestrator::new(Arc::new(mock), ReviewBudget::default())
            .review(snapshot.clone())
            .await
            .unwrap()
    }

    fn db_with_pr(head: &str) -> Db {
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&json!({
            "repo": "o/r", "number": 7, "head_sha": head, "source": "inbox"
        }))
        .unwrap();
        db
    }

    async fn completed_run(head: &str) -> (Db, ReviewRunRecord) {
        let db = db_with_pr(head);
        let snapshot = snapshot(head);
        let run = create_run(&db, "o/r", 7, head, "instructions").unwrap();
        attach_snapshot(&db, &run.id, &snapshot).unwrap();
        complete_run(&db, &run.id, &snapshot, &report(&snapshot).await, "", 0).unwrap();
        let run = load_run(&db, &run.id).unwrap().unwrap();
        (db, run)
    }

    #[test]
    fn schema_creates_all_review_tables() {
        let db = Db::open_memory().unwrap();
        assert_eq!(crate::db::SCHEMA_VERSION, 14);
        for table in ["review_runs", "review_role_results", "review_messages"] {
            let count: i64 = db
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing {table}");
        }
    }

    #[tokio::test]
    async fn run_round_trip_persists_rich_report_activity_and_legacy_projection() {
        let (db, run) = completed_run("head").await;
        assert_eq!(run.status, "complete");
        assert_eq!(
            run.diff_hash,
            diff_hash(&run.snapshot.as_ref().unwrap().diff)
        );
        assert!(run.plan.as_ref().is_some_and(|plan| !plan.is_null()));
        assert_eq!(run.report.as_ref().unwrap().findings.len(), 1);
        let activity = load_activity(&db, &run.id).unwrap();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].wave, 1);
        assert_eq!(activity[0].hunk_ids, ["h0001"]);
        let legacy = db.get_review("o/r", 7).unwrap().unwrap();
        assert_eq!(legacy["head_sha"].as_str(), Some("head"));
        assert!(legacy["summary"].as_str().unwrap().contains("one finding"));
        let bundle = load_bundle(&db, "o/r", 7, "head").unwrap();
        assert!(!bundle.stale);
        assert_eq!(bundle.activity.len(), 1);
        let (rich, _) = crate::review_view::review_props_from_bundle(None, Some(bundle), "zh");
        assert_eq!(rich.run.as_ref().unwrap().id, run.id);
        assert_eq!(rich.report.as_ref().unwrap().findings.len(), 1);
        assert_eq!(rich.activity.len(), 1);
        let (legacy_only, _) = crate::review_view::review_props_with_error(Some(&legacy), "zh");
        assert!(legacy_only.run.is_none() && legacy_only.report.is_none());
        assert!(legacy_only.activity.is_empty() && legacy_only.discussion.is_empty());
        let stale = load_bundle(&db, "o/r", 7, "new-head").unwrap();
        assert!(stale.stale && stale.read_only);
    }

    #[tokio::test]
    async fn interaction_is_idempotent_and_failed_draft_can_resume_discussion() {
        let (db, run) = completed_run("head").await;
        let finding_id = run.report.as_ref().unwrap().findings[0].id.clone();
        let request = ReviewInteraction {
            repo: "o/r".into(),
            number: 7,
            client_id: "client-1".into(),
            text: "explain this finding".into(),
            anchor: ReviewAnchor {
                finding_id: Some(finding_id),
                hunk_id: Some("h0001".into()),
            },
            retry: false,
        };
        let prepared = begin_interaction(&db, &request, "head").unwrap();
        assert_eq!(prepared.action, InteractionAction::Discussion);
        let duplicate = begin_interaction(&db, &request, "head").unwrap();
        assert!(duplicate.idempotent);
        assert_eq!(duplicate.action, InteractionAction::None);
        let mut different = request.clone();
        different.text = "different payload".into();
        assert!(begin_interaction(&db, &different, "head").is_err());

        fail_interaction(&db, prepared.message.id, "mock failure").unwrap();
        let failed = load_message(&db, prepared.message.id).unwrap().unwrap();
        assert_eq!(failed.status, "failed");
        assert!(failed.interaction().is_some());
        let mut retry = request.clone();
        retry.retry = true;
        let retry = begin_interaction(&db, &retry, "head").unwrap();
        assert!(!retry.idempotent);
        assert_eq!(retry.action, InteractionAction::Discussion);

        let mut thread =
            DiscussionThread::new(run.snapshot.clone().unwrap(), run.report.clone().unwrap())
                .unwrap();
        let mock = MockLlm::new([
            MockReply::json(json!({
                "routes": [{"expert_id": "r1-agent-1", "hunk_ids": ["h0001"]}],
            })),
            MockReply::json(json!({
                "answer": "because the guard is missing",
                "citations": [{"hunk_id": "h0001", "start_line": 1}],
            })),
        ]);
        let reply = DiscussionEngine::new(Arc::new(mock), ReviewBudget::default())
            .reply(&mut thread, &request.text)
            .await
            .unwrap();
        complete_discussion(&db, prepared.message.id, &thread, &reply).unwrap();
        let run = load_run(&db, &run.id).unwrap().unwrap();
        let restored = run.discussion.unwrap();
        assert_eq!(restored.history.len(), 2);
        let messages = load_messages(&db, "o/r", 7).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].status, "complete");
        assert_eq!(messages[1].role, "assistant");
    }

    #[test]
    fn failed_initial_review_retries_and_new_clients_start_a_new_run() {
        let db = db_with_pr("head");
        let request = ReviewInteraction {
            repo: "o/r".into(),
            number: 7,
            client_id: "first-client".into(),
            text: "initial review".into(),
            anchor: ReviewAnchor::default(),
            retry: false,
        };
        let prepared = begin_interaction(&db, &request, "head").unwrap();
        assert_eq!(prepared.action, InteractionAction::StartReview);
        let failed_run = create_run(&db, "o/r", 7, "head", "initial review").unwrap();
        assign_message_run(&db, prepared.message.id, &failed_run.id).unwrap();
        fail_run(&db, &failed_run.id, "snapshot failed").unwrap();
        fail_interaction(&db, prepared.message.id, "snapshot failed").unwrap();

        let mut retry_request = request.clone();
        retry_request.retry = true;
        let retry = begin_interaction(&db, &retry_request, "head").unwrap();
        assert_eq!(retry.action, InteractionAction::StartReview);
        assert!(retry.run.is_none());

        let new_client = ReviewInteraction {
            client_id: "second-client".into(),
            ..request
        };
        let new_preparation = begin_interaction(&db, &new_client, "head").unwrap();
        assert_eq!(new_preparation.action, InteractionAction::StartReview);
        assert!(new_preparation.run.is_none());

        let new_run = create_run(&db, "o/r", 7, "head", "initial review").unwrap();
        assign_message_run(&db, retry.message.id, &new_run.id).unwrap();
        assert_ne!(new_run.id, failed_run.id);
        assert_eq!(
            load_message(&db, retry.message.id)
                .unwrap()
                .unwrap()
                .run_id
                .as_deref(),
            Some(new_run.id.as_str())
        );
    }

    #[tokio::test]
    async fn failed_rerun_does_not_hide_successful_report_or_discussion() {
        let (db, successful) = completed_run("head").await;
        let request = ReviewInteraction {
            repo: "o/r".into(),
            number: 7,
            client_id: "report-discussion".into(),
            text: "explain".into(),
            anchor: ReviewAnchor::default(),
            retry: false,
        };
        let prepared = begin_interaction(&db, &request, "head").unwrap();
        db.conn
            .execute(
                "UPDATE review_messages SET status='complete', response_json=?2 WHERE id=?1",
                params![
                    prepared.message.id,
                    json!({"turn_id": "turn-partial", "status": "partial", "answer": "answer"})
                        .to_string()
                ],
            )
            .unwrap();
        let failed = create_run(&db, "o/r", 7, "head", "retry").unwrap();
        attach_snapshot(&db, &failed.id, &snapshot("head")).unwrap();
        fail_run(&db, &failed.id, "model failed").unwrap();

        let projection = load_review_projection(&db, "o/r", 7, "head").unwrap();
        assert_eq!(projection.bundle.run.as_ref().unwrap().id, failed.id);
        assert_eq!(projection.bundle.run.as_ref().unwrap().status, "failed");
        assert_eq!(
            projection.report_run_id.as_deref(),
            Some(successful.id.as_str())
        );
        assert!(projection.bundle.report.is_some());
        assert_eq!(projection.bundle.activity.len(), 1);
        assert_eq!(projection.bundle.messages.len(), 1);
        assert_eq!(
            projection.bundle.messages[0].response.as_ref().unwrap()["status"],
            "partial"
        );
        let (props, _) = crate::review_view::review_props_from_projection(None, projection, "zh");
        assert_eq!(props.report_run_id.as_deref(), Some(successful.id.as_str()));
        assert!(props.report.is_some());

        let new_client = ReviewInteraction {
            client_id: "after-failed-rerun".into(),
            ..request
        };
        let next = begin_interaction(&db, &new_client, "head").unwrap();
        assert_eq!(next.action, InteractionAction::Discussion);
        assert_eq!(next.run.as_ref().unwrap().id, successful.id);
    }

    #[tokio::test]
    async fn copy_and_delete_include_review_graph_without_cross_profile_leaks() {
        let (src, run) = completed_run("head").await;
        let request = ReviewInteraction {
            repo: "o/r".into(),
            number: 7,
            client_id: "copy-draft".into(),
            text: "draft".into(),
            anchor: ReviewAnchor::default(),
            retry: false,
        };
        let source_message = begin_interaction(&src, &request, "head").unwrap().message;
        let dst = Db::open_memory().unwrap();
        dst.conn
            .execute(
                "INSERT INTO review_messages(id, repo, number, client_id, role, content, status,
                created_at, updated_at)
             VALUES (?1, 'other/r', 8, 'unrelated', 'user', 'keep me', 'complete', 't', 't')",
                params![source_message.id],
            )
            .unwrap();
        Db::copy_prs_to_scoped(&src, &dst, "", &[("o/r".into(), 7)]).unwrap();
        Db::copy_prs_to_scoped(&src, &dst, "", &[("o/r".into(), 7)]).unwrap();
        assert!(load_run(&dst, &run.id).unwrap().is_some());
        assert_eq!(load_activity(&dst, &run.id).unwrap().len(), 1);
        let copied_messages = load_messages(&dst, "o/r", 7).unwrap();
        assert_eq!(copied_messages.len(), 1);
        assert_ne!(copied_messages[0].id, source_message.id);
        assert_eq!(copied_messages[0].client_id.as_deref(), Some("copy-draft"));
        assert_eq!(
            load_messages(&dst, "other/r", 8).unwrap()[0].content,
            "keep me"
        );
        src.delete_prs(&[("o/r".into(), 7)]).unwrap();
        assert!(load_run(&src, &run.id).unwrap().is_none());
        assert!(load_activity(&src, &run.id).unwrap().is_empty());
        assert!(load_messages(&src, "o/r", 7).unwrap().is_empty());
        assert!(load_run(&dst, &run.id).unwrap().is_some());
    }

    #[tokio::test]
    async fn completion_rejects_mismatched_head_without_legacy_write() {
        let db = db_with_pr("head-1");
        let first = snapshot("head-1");
        let run = create_run(&db, "o/r", 7, "head-1", "instructions").unwrap();
        attach_snapshot(&db, &run.id, &first).unwrap();
        let second = snapshot("head-2");
        let error = complete_run(&db, &run.id, &second, &report(&second).await, "", 0).unwrap_err();
        assert!(error.to_string().contains("head"));
        assert!(db.get_review("o/r", 7).unwrap().is_none());
        assert_eq!(load_run(&db, &run.id).unwrap().unwrap().status, "running");
    }

    #[test]
    fn migration_from_v12_recreates_review_graph() {
        let path = std::env::temp_dir().join(format!("pr-desk-v14-{}.db", new_run_id()));
        {
            let db = Db::open(&path).unwrap();
            db.conn
                .execute_batch(
                    "DROP TABLE review_messages;
                     DROP TABLE review_role_results;
                     DROP TABLE review_runs;
                     PRAGMA user_version=12;",
                )
                .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let version: i32 = db
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, crate::db::SCHEMA_VERSION);
        create_run(&db, "o/r", 7, "head", "instructions").unwrap();
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn migration_from_v13_backfills_partial_status_without_promoting_score() {
        let path = std::env::temp_dir().join(format!("pr-desk-v14-partial-{}.db", new_run_id()));
        {
            let db = Db::open(&path).unwrap();
            db.upsert_pr(&json!({"repo": "o/r", "number": 7, "head_sha": "head"}))
                .unwrap();
            db.upsert_local_review_scoped(
                "",
                0,
                &json!({
                    "repo": "o/r", "number": 7, "head_sha": "head",
                    "summary": "[partial] incomplete", "status": "partial",
                    "scoring_version": crate::reviewer::QUALITY_SCORING_VERSION,
                    "dimensions": {
                        "readability": 9, "correctness_risk": 9,
                        "test_coverage": 9, "security": 9,
                    },
                    "reviewed_at": "2026-01-01T00:00:00Z"
                }),
            )
            .unwrap();
            db.conn
                .execute_batch("ALTER TABLE reviews DROP COLUMN status; PRAGMA user_version=13;")
                .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(
            db.get_review("o/r", 7).unwrap().unwrap()["status"],
            "partial"
        );
        let high_value: i64 = db
            .conn
            .query_row("SELECT high_value FROM reviews", [], |row| row.get(0))
            .unwrap();
        assert_eq!(high_value, 0);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn partial_legacy_projection_is_never_high_quality() {
        let db = db_with_pr("head");
        let snapshot = snapshot("head");
        let run = create_run(&db, "o/r", 7, "head", "instructions").unwrap();
        attach_snapshot(&db, &run.id, &snapshot).unwrap();
        let mut report = report(&snapshot).await;
        report.status = ReviewStatus::Partial;
        report.score = Some(9.0);
        report.dimensions = json!({
            "readability": 9, "correctness_risk": 9,
            "test_coverage": 9, "security": 9,
        });
        complete_run(&db, &run.id, &snapshot, &report, "", 0).unwrap();
        let high_value: i64 = db
            .conn
            .query_row(
                "SELECT high_value FROM reviews WHERE repo='o/r' AND number=7 AND head_sha='head'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(high_value, 0);
        assert_eq!(load_run(&db, &run.id).unwrap().unwrap().status, "partial");

        let assert_partial_projection = |db: &Db| {
            let high_value: i64 = db
                .conn
                .query_row(
                    "SELECT high_value FROM reviews WHERE repo='o/r' AND number=7 AND head_sha='head'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(high_value, 0);
            assert_eq!(
                db.get_review("o/r", 7).unwrap().unwrap()["status"],
                "partial"
            );
        };
        assert_partial_projection(&db);

        let copied = Db::open_memory().unwrap();
        Db::copy_prs_to_scoped(&db, &copied, "", &[("o/r".into(), 7)]).unwrap();
        assert_partial_projection(&copied);

        let pending = db.unpushed_reviews_for_sync("").unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["status"], "partial");
        let synced = Db::open_memory().unwrap();
        synced.upsert_remote_review(&pending[0]).unwrap();
        assert_partial_projection(&synced);

        let mut legacy_payload = pending[0].clone();
        legacy_payload.as_object_mut().unwrap().remove("status");
        let legacy_synced = Db::open_memory().unwrap();
        legacy_synced.upsert_remote_review(&legacy_payload).unwrap();
        assert_partial_projection(&legacy_synced);
    }

    #[test]
    fn interrupted_run_leaves_recoverable_draft() {
        let db = db_with_pr("head");
        let run = create_run(&db, "o/r", 7, "head", "instructions").unwrap();
        let request = ReviewInteraction {
            repo: "o/r".into(),
            number: 7,
            client_id: "recover-me".into(),
            text: "question".into(),
            anchor: ReviewAnchor::default(),
            retry: false,
        };
        begin_interaction(&db, &request, "head").unwrap();
        interrupt_active_runs(&db, "restart").unwrap();
        let run = load_run(&db, &run.id).unwrap().unwrap();
        assert_eq!(run.status, "failed");
        assert_eq!(run.phase, "interrupted");
        let message = load_messages(&db, "o/r", 7).unwrap().remove(0);
        assert_eq!(message.status, "draft");
        assert_eq!(message.interaction().unwrap().client_id, "recover-me");
    }
}
