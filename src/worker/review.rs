use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use pr_desk_rs::config::Config;
use pr_desk_rs::i18n::{tr, trf};
use pr_desk_rs::reviewer::LlmSettings;
use pr_desk_rs::workbench::mutation as mutation_ops;
use pr_desk_rs::{github, ocr, reviewer};
use serde_json::Value;

use crate::state::{App, LockRecover, Msg, MutationScope, ReviewSettlement};

use super::{
    TaskIdentity, lock_for_task, mutation_scope, refresh_importance_for_keys, register_cancel,
    send_task, wait_cancellable,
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
    pub(in crate::worker) head_sha: String,
}

pub(in crate::worker) async fn fetch_stable_pr_snapshot(
    gh: &github::GitHub,
    repo: &str,
    number: i64,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> anyhow::Result<StablePrSnapshot> {
    for _ in 0..3 {
        let meta = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        let head_sha = meta["head"]["sha"].as_str().unwrap_or("").to_string();
        if head_sha.is_empty() {
            anyhow::bail!("{}", tr(lang, "err_missing_sha"));
        }
        let diff = wait_cancellable(gh.fetch_diff(repo, number), cancel, lang).await?;
        let confirmed = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        if confirmed["head"]["sha"].as_str() == Some(head_sha.as_str()) {
            return Ok(StablePrSnapshot {
                meta,
                diff,
                head_sha,
            });
        }
    }
    anyhow::bail!("PR head 在快照拉取期间持续变化")
}

pub(in crate::worker) fn snapshot_matches_review(
    snapshot: &StablePrSnapshot,
    review: &Value,
) -> bool {
    !snapshot.head_sha.is_empty() && review["head_sha"].as_str() == Some(snapshot.head_sha.as_str())
}

/// 单个预评审任务体：质量评分 + 重要性校准 + OCR 行级评论，结果入库并回送消息。
/// 由 Cmd::RunReview 臂在并发槽位内 tokio::spawn 调用（GitHub 客户端每任务自建）。
pub(in crate::worker) async fn run_review_task(
    cfg: &Config,
    llm: &LlmSettings,
    g: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
) -> bool {
    let lang = cfg.language.as_str();
    let repo = identity.repo.as_str();
    let number = identity.number;
    let cancel = register_cancel(app, &identity.scope);
    send_task(
        msg_tx,
        app,
        identity,
        Msg::ReviewProgress {
            repo: repo.to_string(),
            number,
            text: trf(lang, "review_start", &[repo, &number.to_string()]),
        },
    );
    let tx = msg_tx.clone();
    let app2 = app.clone();
    let identity2 = identity.clone();
    let mut progress = move |text: String| {
        send_task(
            &tx,
            &app2,
            &identity2,
            Msg::ReviewProgress {
                repo: identity2.repo.clone(),
                number: identity2.number,
                text,
            },
        );
    };
    let custom_prompt = std::fs::read_to_string(pr_desk_rs::exe_dir().join("review_prompt.md"))
        .ok()
        .filter(|s| !s.trim().is_empty());
    match wait_cancellable(
        reviewer::run_review(
            llm,
            g,
            repo,
            number,
            &mut progress,
            lang,
            custom_prompt.as_deref(),
        ),
        Some(&cancel),
        lang,
    )
    .await
    {
        Ok(mut v) => {
            progress(tr(lang, "importance_running").into());
            let importance = wait_cancellable(
                async {
                    refresh_importance_for_keys(
                        g,
                        app,
                        msg_tx,
                        &identity.scope,
                        vec![(repo.to_string(), number)],
                    )
                    .await;
                    Ok(())
                },
                Some(&cancel),
                lang,
            )
            .await;
            if importance.is_err()
                || lock_for_task(app, identity).is_none()
                || cancel.load(Ordering::Relaxed)
            {
                return false;
            }
            let mut ocr_snapshot = None;
            let mut snapshot_error = None;
            for _ in 0..2 {
                match fetch_stable_pr_snapshot(g, repo, number, Some(&cancel), lang).await {
                    Ok(snapshot) if snapshot_matches_review(&snapshot, &v) => {
                        ocr_snapshot = Some(snapshot);
                        break;
                    }
                    Ok(_) => {
                        snapshot_error =
                            Some("评分后 PR head 已变化，丢弃不一致的 OCR 快照".to_string());
                    }
                    Err(error) => {
                        snapshot_error = Some(error.to_string());
                        break;
                    }
                }
            }
            if let Some(snapshot) = ocr_snapshot {
                match ocr::run_ocr_review_with_diff(
                    cfg,
                    g,
                    repo,
                    &snapshot.meta,
                    &snapshot.diff,
                    &mut progress,
                    lang,
                    Some(cancel.clone()),
                    None,
                )
                .await
                {
                    Ok(outcome) => {
                        send_task(
                            msg_tx,
                            app,
                            identity,
                            Msg::ReviewProgress {
                                repo: repo.to_string(),
                                number,
                                text: trf(
                                    lang,
                                    "ocr_done_status",
                                    &[
                                        &outcome.comments.len().to_string(),
                                        &outcome.files_reviewed.to_string(),
                                    ],
                                ),
                            },
                        );
                        v["comments"] = Value::Array(outcome.comments);
                    }
                    Err(error) => {
                        tracing::warn!("OCR 明细获取失败 {repo} #{number}: {error}");
                        send_task(
                            msg_tx,
                            app,
                            identity,
                            Msg::Status(trf(lang, "ocr_detail_failed", &[&error.to_string()])),
                        );
                    }
                }
            } else if let Some(error) = snapshot_error {
                tracing::warn!("OCR 稳定快照获取失败 {repo} #{number}: {error}");
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::Status(trf(lang, "ocr_detail_failed", &[&error])),
                );
            }
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            let ok = lock_for_task(app, identity).is_some_and(|a| {
                let expected =
                    MutationScope::new(identity.scope.profile.clone(), identity.scope.generation);
                let current = mutation_scope(&a);
                let saved = mutation_ops::upsert_local_review_checked(
                    &a.db,
                    &expected,
                    &current,
                    &identity.scope.endpoint,
                    &v,
                )
                .is_ok();
                if saved && v["summary"].as_str().unwrap_or("").trim().is_empty() {
                    let _ = a.db.conn.execute(
                        "UPDATE prs SET review_decision=NULL WHERE repo=?1 AND number=?2",
                        rusqlite::params![repo, number],
                    );
                }
                saved
            });
            if ok {
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::ReviewDone {
                        repo: repo.to_string(),
                        number,
                    },
                );
                send_review_settlement(msg_tx, app, identity, true, "done", None);
                true
            } else {
                let error: String = tr(lang, "review_save_failed").into();
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::ReviewFailed {
                        repo: repo.to_string(),
                        number,
                        err: error.clone(),
                    },
                );
                send_review_settlement(
                    msg_tx,
                    app,
                    identity,
                    false,
                    "review_save_failed",
                    Some(error),
                );
                false
            }
        }
        Err(e) => {
            let error = e.to_string();
            send_task(
                msg_tx,
                app,
                identity,
                Msg::ReviewFailed {
                    repo: repo.to_string(),
                    number,
                    err: error.clone(),
                },
            );
            send_review_settlement(msg_tx, app, identity, false, "review_failed", Some(error));
            false
        }
    }
}
