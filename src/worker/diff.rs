use std::sync::{Arc, Mutex, mpsc};

use pr_desk_rs::github;
use pr_desk_rs::i18n::tr;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{App, Cmd, DiffFileData, Msg, parse_diff};

use super::{TaskIdentity, lang_of, lock_for_task, task_identity};

fn parsed(
    identity: &TaskIdentity,
    request_id: Option<u64>,
    head_sha: String,
    files: Vec<DiffFileData>,
) -> Msg {
    let repo = identity.repo.clone();
    let number = identity.number;
    match request_id {
        Some(request_id) => Msg::DiffParsedScoped {
            profile: identity.scope.profile.clone(),
            generation: identity.scope.generation,
            request_id,
            repo,
            number,
            head_sha,
            files,
        },
        None => Msg::DiffParsed {
            repo,
            number,
            head_sha,
            files,
        },
    }
}

fn failed(
    identity: &TaskIdentity,
    request_id: Option<u64>,
    head_sha: String,
    code: &'static str,
    error: String,
) -> Msg {
    let repo = identity.repo.clone();
    let number = identity.number;
    match request_id {
        Some(request_id) => Msg::DiffFailedScoped {
            profile: identity.scope.profile.clone(),
            generation: identity.scope.generation,
            request_id,
            repo,
            number,
            head_sha,
            code,
            error,
        },
        None => Msg::DiffFailed {
            profile: identity.scope.profile.clone(),
            generation: identity.scope.generation,
            repo,
            number,
            head_sha,
            code,
            error,
        },
    }
}

pub(in crate::worker) fn fetch_diff(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    gh: Option<github::GitHub>,
    repo: String,
    number: i64,
    request_id: Option<u64>,
) {
    let identity = task_identity(app, &repo, number);
    let (head_sha, cached) = {
        let Some(a) = lock_for_task(app, &identity) else {
            return;
        };
        let head = match a.db.pr_head_sha(&repo, number) {
            Ok(head) => head.unwrap_or_default(),
            Err(error) => {
                let message = error.to_string();
                drop(a);
                super::send_task(
                    msg_tx,
                    app,
                    &identity,
                    failed(
                        &identity,
                        request_id,
                        String::new(),
                        "diff_head_read_failed",
                        message,
                    ),
                );
                return;
            }
        };
        let cached = match a.db.get_diff_for_head(&repo, number, &head) {
            Ok(cached) => cached,
            Err(error) => {
                let message = error.to_string();
                drop(a);
                super::send_task(
                    msg_tx,
                    app,
                    &identity,
                    failed(
                        &identity,
                        request_id,
                        head,
                        "diff_cache_read_failed",
                        message,
                    ),
                );
                return;
            }
        };
        (head, cached)
    };
    if head_sha.is_empty() {
        let _ = cmd_tx.send(Cmd::FetchPrMeta { repo, number });
        return;
    }
    if let Some(diff) = cached {
        super::send_task(
            msg_tx,
            app,
            &identity,
            parsed(&identity, request_id, head_sha, parse_diff(&diff)),
        );
        return;
    }
    if let Some(g) = gh {
        let app2 = app.clone();
        let tx = msg_tx.clone();
        tokio::spawn(async move {
            match g.fetch_diff(&repo, number).await {
                Ok(diff) => {
                    if let Some(a) = lock_for_task(&app2, &identity) {
                        if let Err(error) = a.db.put_diff_for_head(&repo, number, &head_sha, &diff)
                        {
                            tracing::warn!("diff 缓存写入失败 {repo} #{number}: {error}");
                        }
                    } else {
                        return;
                    }
                    let files = parse_diff(&diff);
                    super::send_task(
                        &tx,
                        &app2,
                        &identity,
                        parsed(&identity, request_id, head_sha, files),
                    );
                    super::send_task(&tx, &app2, &identity, Msg::StatusBarRefresh);
                }
                Err(error) => {
                    super::send_task(
                        &tx,
                        &app2,
                        &identity,
                        failed(
                            &identity,
                            request_id,
                            head_sha,
                            "diff_fetch_failed",
                            error.to_string(),
                        ),
                    );
                }
            }
        });
    } else {
        let lang = lang_of(app);
        super::send_task(
            msg_tx,
            app,
            &identity,
            failed(
                &identity,
                request_id,
                head_sha,
                "github_unconfigured",
                tr(&lang, "cfg_unconfigured").into(),
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::LockRecover;
    use crate::worker::WorkScope;

    #[test]
    fn cached_diff_emits_scoped_request_id() {
        let app = Arc::new(Mutex::new(App::new(
            pr_desk_rs::config::Config::default(),
            pr_desk_rs::db::Db::open_memory().unwrap(),
        )));
        {
            let app = app.lock_recover();
            app.db
                .upsert_pr(&serde_json::json!({
                    "repo": "o/r", "number": 7, "head_sha": "head-1", "source": "inbox"
                }))
                .unwrap();
            app.db
                .put_diff_for_head(
                    "o/r",
                    7,
                    "head-1",
                    "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -0,0 +1 @@\n+new\n",
                )
                .unwrap();
        }
        let (msg_tx, msg_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        fetch_diff(&app, &msg_tx, &cmd_tx, None, "o/r".into(), 7, Some(42));
        match msg_rx.recv().unwrap() {
            Msg::DiffParsedScoped {
                profile,
                generation,
                request_id,
                repo,
                number,
                head_sha,
                ..
            } => {
                assert_eq!(profile, "local");
                assert!(generation > 0);
                assert_eq!(request_id, 42);
                assert_eq!(repo, "o/r");
                assert_eq!(number, 7);
                assert_eq!(head_sha, "head-1");
            }
            _ => panic!("expected DiffParsedScoped"),
        }
    }

    #[test]
    fn scoped_diff_results_keep_request_identity() {
        let identity = TaskIdentity {
            scope: WorkScope {
                profile: "local".into(),
                generation: 3,
                endpoint: String::new(),
            },
            repo: "o/r".into(),
            number: 7,
        };
        for request_id in [1, 2] {
            match parsed(&identity, Some(request_id), "head-1".into(), Vec::new()) {
                Msg::DiffParsedScoped {
                    request_id: actual,
                    generation,
                    ..
                } => {
                    assert_eq!(actual, request_id);
                    assert_eq!(generation, 3);
                }
                _ => panic!("expected scoped parsed result"),
            }
            match failed(
                &identity,
                Some(request_id),
                "head-1".into(),
                "diff_fetch_failed",
                "offline".into(),
            ) {
                Msg::DiffFailedScoped {
                    request_id: actual,
                    generation,
                    ..
                } => {
                    assert_eq!(actual, request_id);
                    assert_eq!(generation, 3);
                }
                _ => panic!("expected scoped failure"),
            }
        }
    }
}
