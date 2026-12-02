use std::sync::{Arc, Mutex, mpsc};

use pr_desk_rs::github;
use pr_desk_rs::i18n::tr;
use serde_json::Value;

use crate::avatars;
use crate::state::{
    App, Msg, NotificationPreviewData, ViewError, notification_diff_file, parse_diff,
    plain_convo_entries,
};

use super::{lang_of, send_task, task_identity};

pub(in crate::worker) trait NotificationFetch {
    async fn convo(&self, repo: &str, number: i64) -> anyhow::Result<Vec<Value>>;
    async fn files(&self, repo: &str, number: i64) -> anyhow::Result<Vec<Value>>;
    async fn diff(&self, repo: &str, number: i64) -> anyhow::Result<String>;
}

impl NotificationFetch for github::GitHub {
    async fn convo(&self, repo: &str, number: i64) -> anyhow::Result<Vec<Value>> {
        self.fetch_pr_convo(repo, number).await
    }

    async fn files(&self, repo: &str, number: i64) -> anyhow::Result<Vec<Value>> {
        self.fetch_pr_files(repo, number).await
    }

    async fn diff(&self, repo: &str, number: i64) -> anyhow::Result<String> {
        self.fetch_diff(repo, number).await
    }
}

struct NotificationSections {
    convo: Result<Vec<Value>, ViewError>,
    files: Result<Vec<Value>, ViewError>,
    diff: Result<String, ViewError>,
}

async fn load_notification_sections<F: NotificationFetch>(
    fetcher: &F,
    repo: &str,
    number: i64,
    kind: &str,
) -> NotificationSections {
    let convo = fetcher
        .convo(repo, number)
        .await
        .map_err(|error| ViewError::new("convo_fetch_failed", error.to_string()));
    let (files, diff) = if kind == "PullRequest" {
        let files = fetcher
            .files(repo, number)
            .await
            .map_err(|error| ViewError::new("files_fetch_failed", error.to_string()));
        let diff = fetcher
            .diff(repo, number)
            .await
            .map_err(|error| ViewError::new("diff_fetch_failed", error.to_string()));
        (files, diff)
    } else {
        (Ok(Vec::new()), Ok(String::new()))
    };
    NotificationSections { convo, files, diff }
}

fn scoped_notification_data(sections: NotificationSections) -> NotificationPreviewData {
    let convo = sections.convo.map(|entries| plain_convo_entries(&entries));
    let files_json = sections.files.and_then(|files| {
        serde_json::to_string(&files)
            .map_err(|error| ViewError::new("files_serialize_failed", error.to_string()))
    });
    let diff = sections.diff.map(|diff| {
        parse_diff(&diff)
            .into_iter()
            .map(notification_diff_file)
            .collect()
    });
    NotificationPreviewData::Ready {
        convo,
        files_json,
        diff,
    }
}

pub(in crate::worker) fn spawn_scoped_notification(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    gh: Option<github::GitHub>,
    thread_id: String,
    request_id: u64,
    repo: String,
    number: i64,
    kind: String,
) {
    let identity = task_identity(app, &repo, number);
    let app2 = app.clone();
    let tx = msg_tx.clone();
    tokio::spawn(async move {
        let profile = identity.scope.profile.clone();
        let data = if let Some(g) = &gh {
            let sections = load_notification_sections(g, &repo, number, &kind).await;
            let data = scoped_notification_data(sections);
            let mut authors: Vec<String> = match &data {
                NotificationPreviewData::Ready {
                    convo: Ok(entries), ..
                } => entries
                    .iter()
                    .map(|entry| entry.author.clone())
                    .filter(|author| !author.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            authors.sort();
            authors.dedup();
            if !authors.is_empty() {
                avatars::prefetch(g, authors).await;
            }
            data
        } else {
            let lang = lang_of(&app2);
            NotificationPreviewData::Failed {
                error: ViewError::new("github_unconfigured", tr(&lang, "cfg_unconfigured")),
            }
        };
        send_task(
            &tx,
            &app2,
            &identity,
            Msg::NotifDetailScoped {
                profile,
                thread_id,
                request_id,
                data,
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingNotificationFetch;

    impl NotificationFetch for FailingNotificationFetch {
        async fn convo(&self, _repo: &str, _number: i64) -> anyhow::Result<Vec<Value>> {
            Err(anyhow::anyhow!("convo offline"))
        }

        async fn files(&self, _repo: &str, _number: i64) -> anyhow::Result<Vec<Value>> {
            Err(anyhow::anyhow!("files offline"))
        }

        async fn diff(&self, _repo: &str, _number: i64) -> anyhow::Result<String> {
            Err(anyhow::anyhow!("diff offline"))
        }
    }

    #[tokio::test]
    async fn scoped_notification_preserves_real_fetch_failures_as_section_errors() {
        let sections =
            load_notification_sections(&FailingNotificationFetch, "o/r", 7, "PullRequest").await;
        let data = scoped_notification_data(sections);
        let NotificationPreviewData::Ready {
            convo,
            files_json,
            diff,
        } = data
        else {
            panic!("sections must retain per-section errors");
        };
        assert_eq!(convo.unwrap_err().code, "convo_fetch_failed");
        assert_eq!(files_json.unwrap_err().code, "files_fetch_failed");
        assert_eq!(diff.unwrap_err().code, "diff_fetch_failed");
    }
}
