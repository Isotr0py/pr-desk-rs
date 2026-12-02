use std::future::Future;
use std::pin::Pin;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestPhase {
    Plan,
    FollowUpPlan,
    Expert,
    DiscussionRoute,
    DiscussionExpert,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmRequest {
    pub system: String,
    pub user: String,
    pub phase: RequestPhase,
    pub agent_id: Option<String>,
}

impl LlmRequest {
    pub fn new(system: impl Into<String>, user: impl Into<String>, phase: RequestPhase) -> Self {
        Self {
            system: system.into(),
            user: user.into(),
            phase,
            agent_id: None,
        }
    }

    pub fn for_agent(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }
}

pub trait LlmClient: Send + Sync {
    fn complete<'a>(
        &'a self,
        request: LlmRequest,
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>>;
}

/// 既有 OpenAI 兼容连接配置。新评审与重要性、OCR 共用这一类型。
#[derive(Clone)]
pub struct LlmSettings {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    client: reqwest::Client,
}

impl LlmSettings {
    pub fn from_config(cfg: &Config) -> Option<Self> {
        let api_key = cfg.llm_key()?;
        let model = cfg.llm_model.clone();
        if model.is_empty() {
            return None;
        }
        let client = crate::http_client(&cfg.proxy, std::time::Duration::from_secs(600))
            .unwrap_or_else(|e| {
                tracing::warn!("代理配置无效，LLM 客户端回退直连: {e}");
                reqwest::Client::builder()
                    .user_agent("pr-desk-rs")
                    .timeout(std::time::Duration::from_secs(600))
                    .build()
                    .unwrap_or_default()
            });
        Some(Self {
            base_url: cfg.llm_base_url.clone(),
            api_key,
            model,
            client,
        })
    }

    pub async fn complete_text(&self, system: &str, user: &str) -> Result<String> {
        self.complete(LlmRequest::new(system, user, RequestPhase::Legacy))
            .await
    }
}

impl LlmClient for LlmSettings {
    fn complete<'a>(
        &'a self,
        request: LlmRequest,
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let messages = json!([
                {"role": "system", "content": request.system},
                {"role": "user", "content": request.user},
            ]);
            let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
            let body = json!({
                "model": self.model,
                "messages": messages,
                "temperature": 0.2,
            });
            let resp = self
                .client
                .post(&url)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .json(&body)
                .send()
                .await
                .context("LLM 请求发送失败")?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                anyhow::bail!(
                    "LLM API {status}: {}",
                    text.chars().take(500).collect::<String>()
                );
            }
            let data: Value = resp.json().await.context("LLM 响应不是 JSON")?;
            data["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_owned)
                .context("LLM 响应缺少 choices[0].message.content")
        })
    }
}

pub(crate) fn parse_json<T: DeserializeOwned>(text: &str) -> Result<T> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "LLM 返回空内容");
    let body = if let Some(open) = text.find("```") {
        let after_open = &text[open + 3..];
        let newline = after_open.find('\n').context("JSON fence 缺少内容")?;
        let language = after_open[..newline].trim();
        anyhow::ensure!(
            language.is_empty() || language.eq_ignore_ascii_case("json"),
            "LLM 输出 fence 必须标记为 json"
        );
        let after_newline = &after_open[newline + 1..];
        let close = after_newline.rfind("```").context("JSON fence 未闭合")?;
        after_newline[..close].trim()
    } else {
        let start = text.find('{').context("LLM 输出没有 JSON 对象")?;
        let end = text.rfind('}').context("LLM 输出没有完整 JSON 对象")?;
        anyhow::ensure!(end > start, "LLM 输出没有完整 JSON 对象");
        &text[start..=end]
    };
    serde_json::from_str(body).context("LLM 输出不符合 JSON schema")
}

#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    pub(crate) struct MockReply {
        pub(crate) result: std::result::Result<String, String>,
        pub(crate) delay: Duration,
    }

    impl MockReply {
        pub(crate) fn json(value: Value) -> Self {
            Self {
                result: Ok(value.to_string()),
                delay: Duration::ZERO,
            }
        }

        pub(crate) fn error(error: impl Into<String>) -> Self {
            Self {
                result: Err(error.into()),
                delay: Duration::ZERO,
            }
        }

        pub(crate) fn delayed(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }
    }

    #[derive(Clone, Default)]
    pub(crate) struct MockLlm {
        replies: Arc<Mutex<VecDeque<MockReply>>>,
        requests: Arc<Mutex<Vec<LlmRequest>>>,
        completions: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl MockLlm {
        pub(crate) fn new(replies: impl IntoIterator<Item = MockReply>) -> Self {
            Self {
                replies: Arc::new(Mutex::new(replies.into_iter().collect())),
                requests: Arc::new(Mutex::new(Vec::new())),
                completions: Arc::new(Mutex::new(Vec::new())),
            }
        }

        pub(crate) fn requests(&self) -> Vec<LlmRequest> {
            self.requests.lock().unwrap().clone()
        }

        pub(crate) fn remaining(&self) -> usize {
            self.replies.lock().unwrap().len()
        }

        #[allow(dead_code)]
        pub(crate) fn completion_order(&self) -> Vec<Option<String>> {
            self.completions.lock().unwrap().clone()
        }
    }

    impl LlmClient for MockLlm {
        fn complete<'a>(
            &'a self,
            request: LlmRequest,
        ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>> {
            Box::pin(async move {
                self.requests.lock().unwrap().push(request.clone());
                let reply = self
                    .replies
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("mock LLM reply exhausted");
                if !reply.delay.is_zero() {
                    tokio::time::sleep(reply.delay).await;
                }
                self.completions.lock().unwrap().push(request.agent_id);
                reply.result.map_err(|error| anyhow::anyhow!(error))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_fenced_json() {
        let plain: Value = parse_json(r#"{"ok":true}"#).unwrap();
        let fenced: Value = parse_json("```json\n{\"ok\":true}\n```").unwrap();
        assert_eq!(plain, fenced);
        assert!(parse_json::<Value>("not json").is_err());
        assert!(parse_json::<Value>("```python\n{}\n```").is_err());
    }
}
