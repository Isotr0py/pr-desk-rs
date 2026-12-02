use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, Result};
use pr_desk_rs::config::Config;
use pr_desk_rs::github;
use pr_desk_rs::i18n::{tr, trf};
use pr_desk_rs::review::discussion::DiscussionThread;
use pr_desk_rs::review::orchestrator::ReviewOrchestrator;
use pr_desk_rs::review::plan::ReviewBudget;
use pr_desk_rs::review::report::ReviewReport;
use pr_desk_rs::review::snapshot::ReviewSnapshot;
use pr_desk_rs::review::store::{
    self, InteractionAction, InteractionPreparation, ReviewInteraction,
};
use pr_desk_rs::reviewer::LlmSettings;
use pr_desk_rs::workbench::MutationScope;
use serde_json::Value;

use crate::state::{
    App, LockRecover, Msg, ReviewInteractionSettlement, ReviewRunEvent, ReviewSettlement,
};

use super::{
    ReviewPrNotFound, TaskIdentity, lock_for_task, register_cancel, send_task, wait_cancellable,
};

pub(in crate::worker) fn send_review_settlement(
    msg_tx: &mpsc::Sender<Msg>,
    app: &Arc<Mutex<App>>,
    identity: &TaskIdentity,
    success: bool,
    code: &'static str,
    error: Option<String>,
) {
    let head_sha = app
        .lock_recover()
        .db
        .pr_head_sha(&identity.repo, identity.number)
        .ok()
        .flatten()
        .filter(|head| !head.is_empty());
    send_review_settlement_at(msg_tx, app, identity, head_sha, success, code, error);
}

fn send_review_settlement_at(
    msg_tx: &mpsc::Sender<Msg>,
    app: &Arc<Mutex<App>>,
    identity: &TaskIdentity,
    head_sha: Option<String>,
    success: bool,
    code: &'static str,
    error: Option<String>,
) {
    send_task(
        msg_tx,
        app,
        identity,
        Msg::ReviewSettled(ReviewSettlement {
            profile: identity.scope.profile.clone(),
            generation: identity.scope.generation,
            repo: identity.repo.clone(),
            number: identity.number,
            head_sha,
            success,
            code,
            error,
        }),
    );
}

pub(in crate::worker) struct StablePrSnapshot {
    pub(in crate::worker) meta: Value,
    pub(in crate::worker) diff: String,
}

pub(in crate::worker) async fn fetch_stable_pr_snapshot(
    gh: &github::GitHub,
    repo: &str,
    number: i64,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> Result<StablePrSnapshot> {
    for _ in 0..3 {
        let meta = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        let head_sha = meta["head"]["sha"].as_str().unwrap_or("").to_string();
        if head_sha.is_empty() {
            anyhow::bail!("{}", tr(lang, "err_missing_sha"));
        }
        let diff = wait_cancellable(gh.fetch_diff(repo, number), cancel, lang).await?;
        let confirmed = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        if confirmed["head"]["sha"].as_str() == Some(head_sha.as_str()) {
            return Ok(StablePrSnapshot { meta, diff });
        }
    }
    anyhow::bail!("PR head 在快照拉取期间持续变化")
}

pub(in crate::worker) trait ReviewSnapshotSource: Send + Sync {
    fn snapshot<'a>(
        &'a self,
        repo: &'a str,
        number: i64,
        instructions: &'a str,
        lang: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<ReviewSnapshot>> + Send + 'a>>;
}

impl ReviewSnapshotSource for github::GitHub {
    fn snapshot<'a>(
        &'a self,
        repo: &'a str,
        number: i64,
        instructions: &'a str,
        lang: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<ReviewSnapshot>> + Send + 'a>> {
        Box::pin(ReviewSnapshot::fetch(
            self,
            repo,
            number,
            Some(instructions),
            lang,
        ))
    }
}

fn run_event(identity: &TaskIdentity, run_id: &str, head_sha: &str) -> ReviewRunEvent {
    ReviewRunEvent {
        profile: identity.scope.profile.clone(),
        generation: identity.scope.generation,
        run_id: run_id.into(),
        repo: identity.repo.clone(),
        number: identity.number,
        head_sha: head_sha.into(),
        status: "running".into(),
        phase: "queued".into(),
        agent_id: None,
        text: String::new(),
    }
}

fn emit_run(
    msg_tx: &mpsc::Sender<Msg>,
    app: &Arc<Mutex<App>>,
    identity: &TaskIdentity,
    event: ReviewRunEvent,
    finished: bool,
) {
    send_task(
        msg_tx,
        app,
        identity,
        if finished {
            Msg::ReviewRunFinished(event)
        } else {
            Msg::ReviewRunProgress(event)
        },
    );
}

fn emit_interaction(
    msg_tx: &mpsc::Sender<Msg>,
    app: &Arc<Mutex<App>>,
    identity: &TaskIdentity,
    run_id: Option<String>,
    client_id: &str,
    head_sha: Option<String>,
    status: &str,
    error: Option<String>,
) {
    send_task(
        msg_tx,
        app,
        identity,
        Msg::ReviewInteractionSettled(ReviewInteractionSettlement {
            profile: identity.scope.profile.clone(),
            generation: identity.scope.generation,
            run_id,
            client_id: client_id.into(),
            repo: identity.repo.clone(),
            number: identity.number,
            head_sha,
            status: status.into(),
            error,
        }),
    );
}

pub(in crate::worker) fn prepare_interaction(
    app: &Arc<Mutex<App>>,
    request: &ReviewInteraction,
) -> Result<InteractionPreparation> {
    let a = app.lock_recover();
    let head =
        a.db.pr_head_sha(&request.repo, request.number)?
            .unwrap_or_default();
    store::begin_interaction(&a.db, request, &head)
}

pub(in crate::worker) fn prepare_interaction_scoped(
    app: &Arc<Mutex<App>>,
    request: &ReviewInteraction,
    expected: &MutationScope,
) -> Result<InteractionPreparation> {
    let a = app.lock_recover();
    let current = MutationScope::new(a.cfg.active_profile.clone(), a.profile_generation);
    expected.ensure_current(&current)?;
    if !a.db.pr_exists(&request.repo, request.number)? {
        return Err(ReviewPrNotFound.into());
    }
    let head =
        a.db.pr_head_sha(&request.repo, request.number)?
            .unwrap_or_default();
    store::begin_interaction(&a.db, request, &head)
}

pub(in crate::worker) fn fail_interaction(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    preparation: &InteractionPreparation,
    code: &'static str,
    error: String,
) {
    if let Some(a) = lock_for_task(app, identity) {
        let _ = store::fail_interaction(&a.db, preparation.message.id, &error);
    }
    let run = preparation.run.as_ref();
    emit_interaction(
        msg_tx,
        app,
        identity,
        run.map(|run| run.id.clone()),
        &preparation.message.client_id.clone().unwrap_or_default(),
        run.map(|run| run.head_sha.clone()),
        "failed",
        Some(error.clone()),
    );
    send_review_settlement_at(
        msg_tx,
        app,
        identity,
        run.map(|run| run.head_sha.clone()),
        false,
        code,
        Some(error),
    );
}

pub(in crate::worker) async fn run_interaction_task(
    cfg: &Config,
    llm: &LlmSettings,
    g: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    request: ReviewInteraction,
    preparation: InteractionPreparation,
) -> bool {
    match preparation.action {
        InteractionAction::StartReview => {
            let instructions = if request.text.trim().is_empty() {
                std::fs::read_to_string(pr_desk_rs::exe_dir().join("review_prompt.md"))
                    .ok()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_default()
            } else {
                request.text.clone()
            };
            start_review(
                cfg,
                Arc::new(llm.clone()),
                g,
                app,
                msg_tx,
                identity,
                instructions,
                Some((preparation.message.id, request.client_id.clone())),
            )
            .await
        }
        InteractionAction::Discussion => {
            discuss(cfg, llm, app, msg_tx, identity, request, preparation).await
        }
        InteractionAction::None => true,
    }
}

pub(in crate::worker) async fn run_review_task(
    cfg: &Config,
    llm: &LlmSettings,
    g: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
) -> bool {
    let instructions = std::fs::read_to_string(pr_desk_rs::exe_dir().join("review_prompt.md"))
        .ok()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_default();
    start_review(
        cfg,
        Arc::new(llm.clone()),
        g,
        app,
        msg_tx,
        identity,
        instructions,
        None,
    )
    .await
}

pub(in crate::worker) async fn start_review<S>(
    cfg: &Config,
    llm: Arc<dyn pr_desk_rs::review::llm::LlmClient>,
    source: &S,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    instructions: String,
    interaction: Option<(i64, String)>,
) -> bool
where
    S: ReviewSnapshotSource + ?Sized,
{
    let lang = cfg.language.as_str();
    let cancel = register_cancel(app, &identity.scope);
    let mut run_id = None;
    let result = start_review_inner(
        llm,
        source,
        app,
        msg_tx,
        identity,
        &instructions,
        lang,
        &cancel,
        interaction.as_ref(),
        &mut run_id,
    )
    .await;
    let Some(run_id) = run_id else {
        let error = result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_else(|| "review run 创建失败".into());
        if let Some((message_id, client_id)) = &interaction {
            if let Some(a) = lock_for_task(app, identity) {
                let _ = store::fail_interaction(&a.db, *message_id, &error);
            }
            emit_interaction(
                msg_tx,
                app,
                identity,
                None,
                client_id,
                None,
                "failed",
                Some(error.clone()),
            );
        }
        send_review_settlement_at(
            msg_tx,
            app,
            identity,
            None,
            false,
            "review_start_failed",
            Some(error),
        );
        return false;
    };
    match result {
        Ok(report) => {
            let status = if report.status == pr_desk_rs::review::report::ReviewStatus::Complete {
                "complete"
            } else {
                "partial"
            };
            let mut event = run_event(identity, &run_id, &report.head_sha);
            event.status = status.into();
            event.phase = "complete".into();
            event.text = report.summary.clone();
            emit_run(msg_tx, app, identity, event, true);
            if let Some((_, client_id)) = interaction {
                emit_interaction(
                    msg_tx,
                    app,
                    identity,
                    Some(run_id.clone()),
                    &client_id,
                    Some(report.head_sha.clone()),
                    status,
                    None,
                );
            }
            send_review_settlement_at(
                msg_tx,
                app,
                identity,
                Some(report.head_sha),
                true,
                if status == "complete" {
                    "done"
                } else {
                    "partial"
                },
                None,
            );
            true
        }
        Err(error) => {
            let error = error.to_string();
            let head = lock_for_task(app, identity).and_then(|a| {
                let _ = store::fail_run(&a.db, &run_id, &error);
                if let Some((message_id, _)) = &interaction {
                    let _ = store::fail_interaction(&a.db, *message_id, &error);
                }
                store::load_run(&a.db, &run_id)
                    .ok()
                    .flatten()
                    .map(|run| run.head_sha)
            });
            let mut event = run_event(identity, &run_id, head.as_deref().unwrap_or(""));
            event.status = "failed".into();
            event.phase = "failed".into();
            event.text = error.clone();
            emit_run(msg_tx, app, identity, event, true);
            if let Some((_, client_id)) = interaction {
                emit_interaction(
                    msg_tx,
                    app,
                    identity,
                    Some(run_id.clone()),
                    &client_id,
                    head.clone(),
                    "failed",
                    Some(error.clone()),
                );
            }
            send_review_settlement_at(
                msg_tx,
                app,
                identity,
                head,
                false,
                "review_failed",
                Some(error),
            );
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_review_inner<S>(
    llm: Arc<dyn pr_desk_rs::review::llm::LlmClient>,
    source: &S,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    instructions: &str,
    lang: &str,
    cancel: &Arc<AtomicBool>,
    interaction: Option<&(i64, String)>,
    run_id: &mut Option<String>,
) -> Result<ReviewReport>
where
    S: ReviewSnapshotSource + ?Sized,
{
    let (run, endpoint) = {
        let a = lock_for_task(app, identity).context("评审 scope 已变化")?;
        let head =
            a.db.pr_head_sha(&identity.repo, identity.number)?
                .unwrap_or_default();
        let run = store::create_run(&a.db, &identity.repo, identity.number, &head, instructions)?;
        if let Some((message_id, _)) = interaction {
            store::assign_message_run(&a.db, *message_id, &run.id)?;
        }
        (run, identity.scope.endpoint.clone())
    };
    *run_id = Some(run.id.clone());
    emit_run(
        msg_tx,
        app,
        identity,
        run_event(identity, &run.id, &run.head_sha),
        false,
    );
    let snapshot = wait_cancellable(
        source.snapshot(&identity.repo, identity.number, instructions, lang),
        Some(cancel),
        lang,
    )
    .await?;
    {
        let a = lock_for_task(app, identity).context("评审 scope 已变化")?;
        store::attach_snapshot(&a.db, &run.id, &snapshot)?;
    }
    let orchestrator = ReviewOrchestrator::new(llm, ReviewBudget::default());
    let tx = msg_tx.clone();
    let app2 = app.clone();
    let identity2 = identity.clone();
    let run_id2 = run.id.clone();
    let head2 = snapshot.head_sha.clone();
    let mut progress = move |text: String| {
        let (phase, agent_id) = if text.contains("第一轮") {
            ("wave_1", Some("team".to_string()))
        } else if text.contains("第二轮") {
            ("wave_2", Some("team".to_string()))
        } else if text.contains("评审完成") {
            ("validating", None)
        } else {
            ("planning", Some("coordinator".to_string()))
        };
        if let Some(a) = lock_for_task(&app2, &identity2) {
            let _ = store::update_phase(&a.db, &run_id2, phase, agent_id.as_deref());
        }
        let mut event = run_event(&identity2, &run_id2, &head2);
        event.phase = phase.into();
        event.agent_id = agent_id;
        event.text = if text.is_empty() {
            trf(
                lang,
                "review_start",
                &[&identity2.repo, &identity2.number.to_string()],
            )
        } else {
            text
        };
        emit_run(&tx, &app2, &identity2, event, false);
    };
    let report = wait_cancellable(
        orchestrator.review_with_progress(snapshot.clone(), &mut progress),
        Some(cancel),
        lang,
    )
    .await?;
    {
        let a = lock_for_task(app, identity).context("评审 scope 已变化")?;
        store::complete_run(&a.db, &run.id, &snapshot, &report, &endpoint, 0)?;
        if let Some((message_id, _)) = interaction {
            store::complete_start_message(&a.db, *message_id, &report)?;
        }
    }
    Ok(report)
}

async fn discuss(
    cfg: &Config,
    llm: &LlmSettings,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    request: ReviewInteraction,
    preparation: InteractionPreparation,
) -> bool {
    let message_id = preparation.message.id;
    let client_id = request.client_id.clone();
    let result = discuss_inner(llm, app, msg_tx, identity, &request, &preparation).await;
    match result {
        Ok((run_id, head_sha, reply)) => {
            let status = if reply.status == pr_desk_rs::review::report::ReviewStatus::Complete {
                "complete"
            } else {
                "partial"
            };
            let mut event = run_event(identity, &run_id, &head_sha);
            event.status = status.into();
            event.phase = "discussion".into();
            event.agent_id = reply.participant_ids.first().cloned();
            event.text = reply.answer.clone();
            emit_run(msg_tx, app, identity, event, true);
            emit_interaction(
                msg_tx,
                app,
                identity,
                Some(run_id),
                &client_id,
                Some(head_sha),
                status,
                None,
            );
            true
        }
        Err(error) => {
            let error = error.to_string();
            if let Some(a) = lock_for_task(app, identity) {
                let _ = store::fail_interaction(&a.db, message_id, &error);
            }
            let run = preparation.run.as_ref();
            emit_interaction(
                msg_tx,
                app,
                identity,
                run.map(|run| run.id.clone()),
                &client_id,
                run.map(|run| run.head_sha.clone()),
                "failed",
                Some(error),
            );
            let _ = cfg;
            false
        }
    }
}

async fn discuss_inner(
    llm: &LlmSettings,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
    request: &ReviewInteraction,
    preparation: &InteractionPreparation,
) -> Result<(
    String,
    String,
    pr_desk_rs::review::discussion::DiscussionReply,
)> {
    let (run, mut thread) = {
        let a = lock_for_task(app, identity).context("讨论 scope 已变化")?;
        let preparation_run = preparation.run.as_ref().context("讨论缺少 run")?;
        let run = store::load_run(&a.db, &preparation_run.id)?.context("讨论 run 不存在")?;
        let current_head =
            a.db.pr_head_sha(&identity.repo, identity.number)?
                .unwrap_or_default();
        anyhow::ensure!(
            !current_head.is_empty() && current_head == run.head_sha,
            "讨论对应旧 head，请发起新评审"
        );
        store::validate_anchor(&run, &request.anchor)?;
        let thread = match run.discussion.clone() {
            Some(thread) => DiscussionThread::from_json(&thread.to_json()?)?,
            None => DiscussionThread::new(
                run.snapshot.clone().context("讨论缺少冻结 snapshot")?,
                run.report.clone().context("讨论需要已完成报告")?,
            )?,
        };
        store::assign_message_run(&a.db, preparation.message.id, &run.id)?;
        (run, thread)
    };
    let mut event = run_event(identity, &run.id, &run.head_sha);
    event.phase = "discussion_route".into();
    event.agent_id = Some("coordinator".into());
    event.text = request.text.clone();
    emit_run(msg_tx, app, identity, event, false);
    let mut question = request.text.clone();
    if let Some(finding_id) = &request.anchor.finding_id {
        question.push_str(&format!("\n关注已验证 finding: {finding_id}"));
    }
    if let Some(hunk_id) = &request.anchor.hunk_id {
        question.push_str(&format!("\n关注真实 hunk: {hunk_id}"));
    }
    let engine = pr_desk_rs::review::discussion::DiscussionEngine::new(
        Arc::new(llm.clone()),
        ReviewBudget::default(),
    );
    let reply = engine.reply(&mut thread, &question).await?;
    let reply_for_store = pr_desk_rs::review::discussion::DiscussionReply {
        turn_id: reply.turn_id.clone(),
        status: reply.status,
        answer: reply.answer.clone(),
        citations: reply.citations.clone(),
        participant_ids: reply.participant_ids.clone(),
        new_expert_ids: reply.new_expert_ids.clone(),
        warnings: reply.warnings.clone(),
    };
    {
        let a = lock_for_task(app, identity).context("讨论 scope 已变化")?;
        store::complete_discussion(&a.db, preparation.message.id, &thread, &reply_for_store)?;
    }
    Ok((run.id, run.head_sha, reply))
}
