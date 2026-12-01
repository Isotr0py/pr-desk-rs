//! 本地 LLM 预评审：桌面端直连 OpenAI 兼容 API 跑代码评审。
//!
//! 行为移植自 astrbot_plugin_github_pr_review 的 reviewer.py / plugin_metadata.py：
//! diff 按文件分块、跳过 lock/生成文件、超限截断并注明；要求模型输出严格 JSON，
//! 解析失败带上原始 prompt、上一轮回复和 RETRY_SUFFIX 重试一次，仍失败则报错。

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::config::Config;
use crate::github::GitHub;

/// 单次评审纳入的 diff 上限（对齐插件 max_diff_files / max_diff_chars 默认值）。
pub const MAX_DIFF_FILES: usize = 30;
pub const MAX_DIFF_CHARS: usize = 60000;

/// 跳过的 lock / 生成文件模式（fnmatch 风格，匹配路径任意段）
const SKIP_PATTERNS: &[&str] = &[
    "*.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "*.min.js",
    "*.min.css",
    "dist/*",
    "*/dist/*",
    "*.pb.go",
    "*.generated.*",
    "*.snap",
];

pub const QUALITY_SCORING_VERSION: &str = "2026-11-29.1";
pub const MIN_QUALITY_SCORE: f64 = 0.0;
pub const MAX_QUALITY_SCORE: f64 = 10.0;
pub const HIGH_QUALITY_THRESHOLD: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityDimensionSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub weight: f64,
}

pub const QUALITY_DIMENSION_SPECS: &[QualityDimensionSpec] = &[
    QualityDimensionSpec {
        key: "readability",
        label: "可读性",
        description: "命名、结构、注释是否清晰易读",
        weight: 0.2,
    },
    QualityDimensionSpec {
        key: "correctness_risk",
        label: "正确性风险",
        description: "逻辑是否可能引入 bug，边界条件是否处理（分数越高风险越低）",
        weight: 0.4,
    },
    QualityDimensionSpec {
        key: "test_coverage",
        label: "测试覆盖",
        description: "改动是否有相应测试，测试是否覆盖关键路径",
        weight: 0.2,
    },
    QualityDimensionSpec {
        key: "security",
        label: "安全",
        description: "是否引入注入、越权、敏感信息泄露等安全隐患",
        weight: 0.2,
    },
];

/// 由规范四维生成评分标准，综合总分始终由应用按固定权重本地计算。
pub fn default_score_rubric() -> String {
    let dimensions = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("- {}（{}）：{}", spec.key, spec.label, spec.description))
        .collect::<Vec<_>>()
        .join("\n");
    let weights = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("{} {}%", spec.key, (spec.weight * 100.0).round()))
        .collect::<Vec<_>>()
        .join("，");
    format!(
        "评分标准（每项 {MIN_QUALITY_SCORE}-{MAX_QUALITY_SCORE} 分）：\n{dimensions}\n\n权重：{weights}。\n请只评定{}个分项，综合总分由应用按上述权重在本地计算。\n变更体量仅用于判断评审覆盖范围，不作为加分或扣分依据。",
        QUALITY_DIMENSION_SPECS.len()
    )
}

/// 评审主 Prompt 模板；评分与输出契约由 build_prompt 统一附加。
/// 变量：{{repo}} {{number}} {{title}} {{author}} {{url}} {{size_info}} {{rubric}} {{diff}} {{note}}
pub const DEFAULT_REVIEW_PROMPT: &str = "\
请对以下 GitHub Pull Request 进行代码预评审。

仓库：{{repo}}
PR：#{{number}} {{title}}
作者：{{author}}
链接：{{url}}
{{size_info}}

{{rubric}}

以下是该 PR 的 diff（已过滤 lock/生成文件）：
```diff
{{diff}}
```
{{note}}
";

/// JSON 解析失败后的重试纠正消息（plugin_metadata.py RETRY_SUFFIX 文案移植）
pub const RETRY_SUFFIX: &str = "\n\n你上一次的回复无法被解析为 JSON。请严格只输出一个 JSON 对象，不要包含任何解释文字或 markdown 代码块标记。";

/// LLM 评审使用的系统提示词。
pub const DEFAULT_REVIEWER_PERSONA: &str = "\
你是一位资深代码评审专家，擅长快速发现代码中的逻辑错误、安全风险与可维护性问题。\
评审时请检查 diff 覆盖是否完整，并在覆盖不足时明确说明。\
评审请用中文，客观严格，结论必须是指定格式的 JSON。";

/// LLM 连接参数；api_key 或 model 缺失时 from_config 返回 None（预评审不可用）。
/// client 复用（连接池/TLS 复用），超时 600s——评审生成本来就慢，不用 GitHub 的 30s。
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
                // 代理配置非法不应让预评审整个不可用：回退直连并告警
                //（设置页保存时已校验，只有手改 config.toml 才会走到这里）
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
        let messages = json!([
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ]);
        chat_completion_messages(self, messages).await
    }
}

/// 评审 prompt 的 PR 元信息。
#[derive(Debug)]
pub struct PrMeta {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub head_sha: String,
}

const STABLE_SNAPSHOT_ATTEMPTS: usize = 3;

#[derive(Debug)]
struct MissingPrHeadSha;

impl std::fmt::Display for MissingPrHeadSha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub PR meta missing head.sha")
    }
}

impl std::error::Error for MissingPrHeadSha {}

fn pr_head_sha(raw: &Value) -> Result<&str> {
    raw["head"]["sha"]
        .as_str()
        .filter(|sha| !sha.is_empty())
        .ok_or_else(|| MissingPrHeadSha.into())
}

fn pr_meta_from_raw(repo: &str, number: i64, raw: &Value) -> Result<PrMeta> {
    Ok(PrMeta {
        repo: repo.to_string(),
        number,
        title: raw["title"].as_str().unwrap_or("").to_string(),
        author: raw["user"]["login"].as_str().unwrap_or("").to_string(),
        url: raw["html_url"].as_str().unwrap_or("").to_string(),
        head_sha: pr_head_sha(raw)?.to_string(),
    })
}

async fn fetch_stable_pr_snapshot_with<MetaFuture, DiffFuture, FetchMeta, FetchDiff>(
    repo: &str,
    number: i64,
    mut fetch_meta: FetchMeta,
    mut fetch_diff: FetchDiff,
) -> Result<(PrMeta, String)>
where
    MetaFuture: std::future::Future<Output = Result<Value>>,
    DiffFuture: std::future::Future<Output = Result<String>>,
    FetchMeta: FnMut() -> MetaFuture,
    FetchDiff: FnMut() -> DiffFuture,
{
    for _ in 0..STABLE_SNAPSHOT_ATTEMPTS {
        let before = fetch_meta().await?;
        let meta = pr_meta_from_raw(repo, number, &before)?;
        let diff = fetch_diff().await?;
        let after = fetch_meta().await?;
        if pr_head_sha(&after)? == meta.head_sha {
            return Ok((meta, diff));
        }
    }
    anyhow::bail!("PR {repo} #{number} 的 head 在拉取 diff 期间持续变化，请重试")
}

/// 拉取同一 head 提交的 PR 元信息与 diff；head 变化时从头有限重试。
pub async fn fetch_stable_pr_snapshot(
    g: &GitHub,
    repo: &str,
    number: i64,
) -> anyhow::Result<(PrMeta, String)> {
    let meta_g = g.clone();
    let diff_g = g.clone();
    let meta_repo = repo.to_string();
    let diff_repo = repo.to_string();
    fetch_stable_pr_snapshot_with(
        repo,
        number,
        move || {
            let g = meta_g.clone();
            let repo = meta_repo.clone();
            async move { g.fetch_pr_meta(&repo, number).await }
        },
        move || {
            let g = diff_g.clone();
            let repo = diff_repo.clone();
            async move { g.fetch_diff(&repo, number).await }
        },
    )
    .await
}

/// 变更规模统计（注入 prompt 的体量说明 + 结果 JSON 的体量字段）。
pub struct SizeStats {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
}

/// PR 体量标签：XS <10 行，S <50，M <250，L <1000，XL ≥1000（行数 = 增+删）。
pub fn size_label(additions: i64, deletions: i64) -> &'static str {
    let lines = additions + deletions;
    if lines < 10 {
        "XS"
    } else if lines < 50 {
        "S"
    } else if lines < 250 {
        "M"
    } else if lines < 1000 {
        "L"
    } else {
        "XL"
    }
}

/// 把 SizeStats 渲染为注入 prompt 的规模说明行（空统计返回空串）。
pub fn build_size_info(stats: Option<&SizeStats>) -> String {
    let Some(stats) = stats else {
        return String::new();
    };
    let adds = stats.additions;
    let dels = stats.deletions;
    let files = stats.files_changed;
    let label = size_label(adds, dels);
    let avg = if files > 0 {
        ((adds + dels) as f64 / files as f64 * 10.0).round() / 10.0
    } else {
        0.0
    };
    format!(
        "变更规模：+{adds}/-{dels}，共 {files} 个文件，体量 {label}（平均约 {avg:.1} 行/文件）。"
    )
}

/// Python fnmatch 语义：`*` 跨 `/` 匹配任意字符序列，`?` 匹配单个字符。
fn fnmatch(name: &str, pattern: &str) -> bool {
    fn rec(n: &[char], p: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|i| rec(&n[i..], &p[1..])),
            Some('?') => !n.is_empty() && rec(&n[1..], &p[1..]),
            Some(c) => !n.is_empty() && n[0] == *c && rec(&n[1..], &p[1..]),
        }
    }
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    rec(&n, &p)
}

/// 路径是否命中 lock / 生成文件跳过模式（全路径或 basename 匹配其一即跳过）。
fn path_skipped(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    SKIP_PATTERNS
        .iter()
        .any(|pat| fnmatch(path, pat) || fnmatch(base, pat))
}

/// 把 unified patch 按 `diff --git` 头拆成 [(path, chunk), ...]。
pub fn split_diff_files(patch: &str) -> Vec<(String, String)> {
    crate::diffview::split_files(patch)
}

/// 过滤 lock/生成文件并按上限截断。
/// 返回 (diff_text, included_files, omitted_files)；omitted 含被跳过的 lock/生成文件。
pub fn filter_diff(
    patch: &str,
    max_files: usize,
    max_chars: usize,
) -> (String, Vec<String>, Vec<String>) {
    let chunks = split_diff_files(patch);
    let mut included: Vec<(String, String)> = Vec::new();
    let mut omitted: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut total = 0usize;
    for (path, chunk) in chunks {
        if path_skipped(&path) {
            skipped.push(path);
            continue;
        }
        if included.len() >= max_files || (total > 0 && total + chunk.len() > max_chars) {
            omitted.push(path);
            continue;
        }
        total += chunk.len();
        included.push((path, chunk));
    }
    let diff_text: String = included.iter().map(|(_, c)| c.as_str()).collect();
    omitted.extend(skipped);
    (
        diff_text,
        included.into_iter().map(|(p, _)| p).collect(),
        omitted,
    )
}

/// 由规范四维生成不可移除的 JSON 与摘要输出契约。
pub fn output_contract() -> String {
    let example = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("\"{}\": 8", spec.key))
        .collect::<Vec<_>>()
        .join(", ");
    let names = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| spec.key)
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "请只输出一个严格的 JSON 对象（不要输出任何其他文字、不要使用 markdown 代码块），格式：\n{{\"dimensions\": {{{example}}},\n \"summary\": \"……\",\n \"flagged_files\": [{{\"path\": \"src/foo.py\", \"issue\": \"具体问题描述\"}}]}}\n硬性要求：\n- dimensions 必须且只能包含 {names} {}个键，缺一不可，值必须为 {MIN_QUALITY_SCORE}-{MAX_QUALITY_SCORE} 的有限数值；\n- 变更规模仅用于判断评审覆盖范围，不据此加分或扣分；\n- summary 用中文、Markdown 分点格式，两节：「**优点**」逐条列点；「**风险与建议**」逐条列点并指出具体文件/位置（无风险写「无明显风险」）；总共不超过 300 字，禁止写成一整段；\n- flagged_files 只列出确有问题的文件，没有问题则为空数组。",
        QUALITY_DIMENSION_SPECS.len()
    )
}

/// 组装评审 prompt；被截断/跳过的文件以注释形式附在末尾。
/// rubric 为空（或全空白）时使用 default_score_rubric。
/// custom_template 非空时替代 DEFAULT_REVIEW_PROMPT 作为主模板（变量同）。
/// 模板未包含 rubric 占位符时自动追加 rubric；所有模板统一追加输出契约。
pub fn build_prompt(
    meta: &PrMeta,
    diff_text: &str,
    omitted: &[String],
    rubric: &str,
    size_stats: Option<&SizeStats>,
    custom_template: Option<&str>,
) -> String {
    let mut notes: Vec<String> = Vec::new();
    if !omitted.is_empty() {
        let mut shown = omitted
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        if omitted.len() > 20 {
            shown.push_str(" 等");
        }
        notes.push(format!(
            "注意：diff 过长已截断，以下 {} 个文件未包含在内（含 lock/生成文件），评审时请说明这一点：{shown}",
            omitted.len()
        ));
    }
    let rubric = if rubric.trim().is_empty() {
        default_score_rubric()
    } else {
        rubric.trim().to_string()
    };
    let template = match custom_template {
        Some(t) if !t.trim().is_empty() => t,
        _ => DEFAULT_REVIEW_PROMPT,
    };
    let has_rubric_slot = template.contains("{{rubric}}");
    let rendered = template
        .replace("{{repo}}", &meta.repo)
        .replace("{{number}}", &meta.number.to_string())
        .replace("{{title}}", &meta.title)
        .replace("{{author}}", &meta.author)
        .replace("{{url}}", &meta.url)
        .replace("{{size_info}}", &build_size_info(size_stats))
        .replace("{{rubric}}", &rubric)
        .replace("{{diff}}", diff_text)
        .replace("{{note}}", &notes.join("\n"));
    let mut sections = vec![rendered.trim_end().to_string()];
    if !has_rubric_slot {
        sections.push(rubric);
    }
    sections.push(output_contract());
    sections.join("\n\n")
}

/// JSON 值转字符串：字符串原样，标量 to_string，其余/缺失为 ""。
fn jstr(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// 校验规范四维评分并在本地计算综合总分，四舍五入保留一位小数。
pub fn calculate_overall_score(dimensions: &Value) -> Option<f64> {
    let dimensions = dimensions.as_object()?;
    if dimensions.len() != QUALITY_DIMENSION_SPECS.len() {
        return None;
    }
    let mut score = 0.0;
    for spec in QUALITY_DIMENSION_SPECS {
        let value = dimensions.get(spec.key)?.as_f64()?;
        if !value.is_finite() || !(MIN_QUALITY_SCORE..=MAX_QUALITY_SCORE).contains(&value) {
            return None;
        }
        score += value * spec.weight;
    }
    Some((score * 10.0).round() / 10.0)
}

pub fn is_high_quality(score: f64) -> bool {
    score >= HIGH_QUALITY_THRESHOLD
}

/// 从 LLM 回复中提取严格 JSON 评审结果。
/// 剥离 markdown 代码块围栏后解析；必须且只能包含规范四维，模型总分不参与计算。失败返回 None。
pub fn parse_review_json(text: &str) -> Option<Value> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    let extracted = if let Some(open) = s.find("```") {
        // 围栏内：取第一个 { 到围栏结束前的最后一个 }
        let after = &s[open + 3..];
        let after = after.strip_prefix("json").unwrap_or(after);
        let body = match after.find("```") {
            Some(close) => &after[..close],
            None => after,
        };
        let start = body.find('{')?;
        let end = body.rfind('}')?;
        if end <= start {
            return None;
        }
        &body[start..=end]
    } else {
        // 无围栏时截取第一个 { 到最后一个 }
        let start = s.find('{')?;
        let end = s.rfind('}')?;
        if end <= start {
            return None;
        }
        &s[start..=end]
    };
    let data: Value = serde_json::from_str(extracted).ok()?;
    if !data.is_object() {
        return None;
    }
    let dimensions = data.get("dimensions")?;
    let score = calculate_overall_score(dimensions)?;
    let flagged_files: Vec<Value> = match data.get("flagged_files") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|f| f.is_object())
            .map(|f| {
                json!({
                    "path": jstr(f.get("path")),
                    "issue": jstr(f.get("issue")),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(json!({
        "score": score,
        "dimensions": dimensions,
        "summary": jstr(data.get("summary")),
        "flagged_files": flagged_files,
    }))
}

/// 统计 diff 文本的增/删行数，与 Files 视图和列表共用 hunk 统计口径。
fn diff_line_stats(diff_text: &str) -> (i64, i64) {
    let stats = crate::diffview::diff_stats(diff_text);
    (stats.adds as i64, stats.dels as i64)
}

fn chat_messages(user_prompt: &str, previous_reply: Option<&str>) -> Value {
    let mut messages = vec![
        json!({"role": "system", "content": DEFAULT_REVIEWER_PERSONA}),
        json!({"role": "user", "content": user_prompt}),
    ];
    if let Some(reply) = previous_reply {
        messages.push(json!({"role": "assistant", "content": reply}));
        messages.push(json!({"role": "user", "content": RETRY_SUFFIX.trim()}));
    }
    Value::Array(messages)
}

async fn chat_completion_messages(llm: &LlmSettings, messages: Value) -> Result<String> {
    let url = format!("{}/chat/completions", llm.base_url.trim_end_matches('/'));
    let body = json!({
        "model": llm.model,
        "messages": messages,
        "temperature": 0.2,
    });
    let resp = llm
        .client
        .post(&url)
        .header("Authorization", format!("Bearer {}", llm.api_key))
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
        .map(|s| s.to_string())
        .context("LLM 响应缺少 choices[0].message.content")
}

/// 调用 OpenAI 兼容 chat/completions，返回 assistant 文本；重试时带上上一轮回复。
async fn chat_completion(
    llm: &LlmSettings,
    user_prompt: &str,
    previous_reply: Option<&str>,
) -> Result<String> {
    chat_completion_messages(llm, chat_messages(user_prompt, previous_reply)).await
}

/// 本地预评审主流程：拉取同一 head 的 PR 元信息 + diff → 过滤 → LLM 评审 → 组装结果 JSON。
/// 返回的 JSON 可直接传给 Db::upsert_review。
/// lang："zh"/"en"，进度回调与失败摘要的文案语言（LLM prompt 本身保持中文）。
/// custom_prompt：用户在设置里自定义的评审模板（None/空 = 用默认模板）；
/// 自定义模板自动保留 rubric 并追加输出契约，JSON 与摘要格式不会被破坏。
pub async fn run_review(
    llm: &LlmSettings,
    gh: &GitHub,
    repo: &str,
    number: i64,
    progress: &mut (dyn FnMut(String) + Send),
    lang: &str,
    custom_prompt: Option<&str>,
) -> Result<Value> {
    use crate::i18n::{tr, trf};
    progress(tr(lang, "prog_fetch_pr").into());
    let (meta, diff_full) = fetch_stable_pr_snapshot(gh, repo, number)
        .await
        .map_err(|error| {
            if error.downcast_ref::<MissingPrHeadSha>().is_some() {
                anyhow::anyhow!(tr(lang, "err_missing_sha"))
            } else {
                error
            }
        })?;
    let head_sha = meta.head_sha.clone();

    progress(tr(lang, "prog_fetch_diff").into());
    let (diff_text, included, omitted) = filter_diff(&diff_full, MAX_DIFF_FILES, MAX_DIFF_CHARS);

    let (additions, deletions) = diff_line_stats(&diff_text);
    let files_changed = included.len() as i64;
    // diff 被截断或文件被 omit（含 lock/生成文件跳过）时置 1
    let oversized = if omitted.is_empty() { 0 } else { 1 };
    let stats = SizeStats {
        files_changed,
        additions,
        deletions,
    };
    let reviewed_at = crate::db::now();
    let size_label = size_label(additions, deletions);

    let base = json!({
        "repo": repo,
        "number": number,
        "head_sha": head_sha,
        "reviewed_at": reviewed_at,
        "oversized": oversized,
        "files_changed": files_changed,
        "additions": additions,
        "deletions": deletions,
        "size_label": size_label,
    });
    let finish = |score: Value, dimensions: Value, summary: String, flagged_files: Value| {
        let high_value = if score.as_f64().is_some_and(is_high_quality) {
            1
        } else {
            0
        };
        let mut out = base.clone();
        out["score"] = score;
        out["high_value"] = json!(high_value);
        out["dimensions"] = dimensions;
        out["summary"] = json!(summary);
        out["flagged_files"] = flagged_files;
        out
    };

    if diff_text.trim().is_empty() {
        // 对齐插件：diff 为空（可能全部为 lock/生成文件）时不调 LLM，score 记 NULL
        return Ok(finish(
            Value::Null,
            json!({}),
            tr(lang, "empty_diff_summary").into(),
            json!([]),
        ));
    }

    let prompt = build_prompt(&meta, &diff_text, &omitted, "", Some(&stats), custom_prompt);

    progress(tr(lang, "prog_llm_review").into());
    let mut last_raw = String::new();
    let mut parsed = None;
    for _ in 0..2 {
        let previous_reply = if last_raw.is_empty() {
            None
        } else {
            Some(last_raw.as_str())
        };
        let raw = chat_completion(llm, &prompt, previous_reply).await?;
        let raw = raw.trim().to_string();
        if raw.is_empty() {
            continue;
        }
        last_raw = raw.clone();
        if let Some(p) = parse_review_json(&raw) {
            parsed = Some(p);
            break;
        }
    }

    progress(tr(lang, "prog_parse_review").into());
    let Some(mut parsed) = parsed else {
        anyhow::bail!(
            "{}",
            trf(
                lang,
                "err_parse_failed",
                &[&last_raw.chars().take(200).collect::<String>()]
            )
        );
    };
    if !omitted.is_empty() {
        let summary = parsed["summary"].as_str().unwrap_or("").to_string();
        parsed["summary"] = json!(format!(
            "{summary}\n{}",
            trf(lang, "oversized_note", &[&omitted.len().to_string()])
        ));
    }
    Ok(finish(
        parsed["score"].clone(),
        parsed["dimensions"].clone(),
        parsed["summary"].as_str().unwrap_or("").to_string(),
        parsed["flagged_files"].clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_DIFF: &str = "\
diff --git a/src/a.rs b/src/a.rs
index 111..222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,3 @@
 fn a() {}
+fn b() {}
 fn c() {}
diff --git a/yarn.lock b/yarn.lock
index 333..444 100644
--- a/yarn.lock
+++ b/yarn.lock
@@ -1 +1 @@
-old
+new
diff --git a/dist/bundle.js b/dist/bundle.js
index 555..666 100644
--- a/dist/bundle.js
+++ b/dist/bundle.js
@@ -1 +1 @@
-x
+y
";

    #[test]
    fn size_label_thresholds() {
        assert_eq!(size_label(0, 0), "XS");
        assert_eq!(size_label(5, 4), "XS");
        assert_eq!(size_label(5, 5), "S");
        assert_eq!(size_label(30, 19), "S");
        assert_eq!(size_label(30, 20), "M");
        assert_eq!(size_label(200, 49), "M");
        assert_eq!(size_label(200, 50), "L");
        assert_eq!(size_label(500, 499), "L");
        assert_eq!(size_label(500, 500), "XL");
    }

    #[test]
    fn size_info_rendering() {
        assert_eq!(build_size_info(None), "");
        let s = SizeStats {
            files_changed: 3,
            additions: 90,
            deletions: 10,
        };
        assert_eq!(
            build_size_info(Some(&s)),
            "变更规模：+90/-10，共 3 个文件，体量 M（平均约 33.3 行/文件）。"
        );
        let zero = SizeStats {
            files_changed: 0,
            additions: 0,
            deletions: 0,
        };
        assert_eq!(
            build_size_info(Some(&zero)),
            "变更规模：+0/-0，共 0 个文件，体量 XS（平均约 0.0 行/文件）。"
        );
    }

    #[test]
    fn path_skipped_patterns() {
        assert!(path_skipped("yarn.lock"));
        assert!(path_skipped("sub/dir/yarn.lock"));
        assert!(path_skipped("foo/package-lock.json"));
        assert!(path_skipped("web/app.min.js"));
        assert!(path_skipped("dist/bundle.js"));
        assert!(path_skipped("web/dist/bundle.js"));
        assert!(path_skipped("proto/x.pb.go"));
        assert!(path_skipped("gen/api.generated.ts"));
        assert!(path_skipped("__snapshots__/a.snap"));
        assert!(path_skipped("deps/cargo.lock"));
        assert!(!path_skipped("src/main.rs"));
        assert!(!path_skipped("src/lock.rs"));
        assert!(!path_skipped("src/distributed.rs"));
    }

    #[test]
    fn split_diff_files_basic() {
        let chunks = split_diff_files(SAMPLE_DIFF);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].0, "src/a.rs");
        assert!(chunks[0].1.starts_with("diff --git a/src/a.rs"));
        assert!(chunks[0].1.ends_with("fn c() {}\n"));
        assert_eq!(chunks[1].0, "yarn.lock");
        assert_eq!(chunks[2].0, "dist/bundle.js");
        assert!(split_diff_files("").is_empty());
        assert!(split_diff_files("no diff here").is_empty());
    }

    #[test]
    fn quoted_only_diff_is_not_empty() {
        let diff = "\
diff --git \"a/\\346\\226\\207.rs\" \"b/\\346\\226\\207.rs\"
index 111..222 100644
--- \"a/\\346\\226\\207.rs\"
+++ \"b/\\346\\226\\207.rs\"
@@ -1 +1 @@
-old
+new
";
        let chunks = split_diff_files(diff);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].0, "文.rs");

        let (text, included, omitted) = filter_diff(diff, 30, 60000);
        assert!(!text.trim().is_empty());
        assert_eq!(included, vec!["文.rs".to_string()]);
        assert!(omitted.is_empty());
    }

    fn snapshot_meta(head: &str, title: &str) -> Value {
        json!({
            "head": {"sha": head},
            "title": title,
            "user": {"login": "alice"},
            "html_url": "https://github.com/o/r/pull/7",
        })
    }

    #[tokio::test]
    async fn stable_snapshot_retries_after_head_changes() {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        let metas = Arc::new(Mutex::new(VecDeque::from([
            snapshot_meta("old", "old title"),
            snapshot_meta("new", "new title"),
            snapshot_meta("new", "new title"),
            snapshot_meta("new", "new title"),
        ])));
        let diffs = Arc::new(Mutex::new(VecDeque::from([
            "old diff".to_string(),
            "new diff".to_string(),
        ])));
        let meta_responses = metas.clone();
        let diff_responses = diffs.clone();
        let (meta, diff) = fetch_stable_pr_snapshot_with(
            "o/r",
            7,
            move || {
                let raw = meta_responses.lock().unwrap().pop_front().unwrap();
                std::future::ready(Ok(raw))
            },
            move || {
                let diff = diff_responses.lock().unwrap().pop_front().unwrap();
                std::future::ready(Ok(diff))
            },
        )
        .await
        .unwrap();

        assert_eq!(meta.head_sha, "new");
        assert_eq!(meta.title, "new title");
        assert_eq!(diff, "new diff");
        assert!(metas.lock().unwrap().is_empty());
        assert!(diffs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stable_snapshot_stops_after_finite_head_changes() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let meta_calls = Arc::new(AtomicUsize::new(0));
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let meta_counter = meta_calls.clone();
        let diff_counter = diff_calls.clone();
        let error = fetch_stable_pr_snapshot_with(
            "o/r",
            7,
            move || {
                let call = meta_counter.fetch_add(1, Ordering::Relaxed) + 1;
                std::future::ready(Ok(snapshot_meta(&format!("head-{call}"), "changing")))
            },
            move || {
                let call = diff_counter.fetch_add(1, Ordering::Relaxed) + 1;
                std::future::ready(Ok(format!("diff-{call}")))
            },
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("持续变化"));
        assert_eq!(meta_calls.load(Ordering::Relaxed), 6);
        assert_eq!(diff_calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn filter_diff_skips_lock_and_generated() {
        let (text, included, omitted) = filter_diff(SAMPLE_DIFF, 30, 60000);
        assert_eq!(included, vec!["src/a.rs".to_string()]);
        assert!(text.contains("fn b()"));
        assert!(!text.contains("yarn.lock"));
        // omitted = 截断省略 + 跳过（lock/生成文件排在后面）
        assert_eq!(
            omitted,
            vec!["yarn.lock".to_string(), "dist/bundle.js".to_string()]
        );
    }

    #[test]
    fn filter_diff_max_files_and_chars() {
        let (_t, included, omitted) = filter_diff(SAMPLE_DIFF, 0, 60000);
        assert!(included.is_empty());
        assert_eq!(
            omitted,
            vec![
                "src/a.rs".to_string(),
                "yarn.lock".to_string(),
                "dist/bundle.js".to_string()
            ]
        );

        // 字符上限：第一个文件纳入后 total 超限，后续省略；但首文件即使超限也纳入（total==0 不截断）
        let (text, included, omitted) = filter_diff(SAMPLE_DIFF, 30, 10);
        assert_eq!(included, vec!["src/a.rs".to_string()]);
        assert_eq!(text.len(), chunks_len(SAMPLE_DIFF, "src/a.rs"));
        assert_eq!(
            omitted,
            vec!["yarn.lock".to_string(), "dist/bundle.js".to_string()]
        );
    }

    fn chunks_len(patch: &str, path: &str) -> usize {
        split_diff_files(patch)
            .into_iter()
            .find(|(p, _)| p == path)
            .map(|(_, c)| c.len())
            .unwrap()
    }

    #[test]
    fn build_prompt_substitutes_vars() {
        let meta = PrMeta {
            repo: "o/r".into(),
            number: 42,
            title: "标题".into(),
            author: "alice".into(),
            url: "https://github.com/o/r/pull/42".into(),
            head_sha: "head".into(),
        };
        let stats = SizeStats {
            files_changed: 1,
            additions: 1,
            deletions: 0,
        };
        let p = build_prompt(&meta, "DIFF_BODY", &[], "", Some(&stats), None);
        assert!(p.contains("仓库：o/r"));
        assert!(p.contains("PR：#42 标题"));
        assert!(p.contains("作者：alice"));
        assert!(p.contains("链接：https://github.com/o/r/pull/42"));
        assert!(p.contains("变更规模：+1/-0，共 1 个文件，体量 XS"));
        assert!(p.contains("```diff\nDIFF_BODY\n```"));
        assert!(p.contains("评分标准（每项 0-10 分）："));
        assert!(p.contains("readability 20%，correctness_risk 40%"));
        assert!(p.contains("变更体量仅用于判断评审覆盖范围，不作为加分或扣分依据"));
        assert!(p.contains("dimensions 必须且只能包含"));
        assert!(p.contains("总共不超过 300 字"));
        assert!(!p.contains("overall_score"));
        assert!(!p.contains("{{"));

        let custom = build_prompt(&meta, "D", &[], "自定义标准", None, None);
        assert!(custom.contains("自定义标准"));
        assert!(!custom.contains("评分标准（每项 0-10 分）："));
    }

    #[test]
    fn build_prompt_custom_template_keeps_scoring_and_output_contract() {
        let meta = PrMeta {
            repo: "o/r".into(),
            number: 42,
            title: "标题".into(),
            author: "alice".into(),
            url: "u".into(),
            head_sha: "head".into(),
        };
        let p = build_prompt(
            &meta,
            "DIFF",
            &[],
            "自定义标准",
            None,
            Some("自定义视角评审 {{repo}}#{{number}}\n{{diff}}"),
        );
        assert!(p.contains("自定义视角评审 o/r#42"));
        assert!(p.contains("DIFF"));
        assert!(p.contains("自定义标准"));
        assert!(!p.contains("overall_score"));
        assert!(p.contains("dimensions 必须且只能包含"));
        assert!(p.contains("值必须为 0-10 的有限数值"));
        assert!(p.contains("summary 用中文、Markdown 分点格式"));
        assert!(p.contains("总共不超过 300 字"));
        assert_eq!(p.matches("请只输出一个严格的 JSON 对象").count(), 1);
        assert!(!p.contains("{{"));

        let with_rubric_slot = build_prompt(
            &meta,
            "DIFF",
            &[],
            "自定义标准",
            None,
            Some("{{rubric}}\n{{diff}}"),
        );
        assert_eq!(with_rubric_slot.matches("自定义标准").count(), 1);
    }

    #[test]
    fn quality_specs_drive_rubric_and_output_contract() {
        assert!(!QUALITY_SCORING_VERSION.is_empty());
        assert_eq!(QUALITY_DIMENSION_SPECS.len(), 4);
        assert_eq!(
            QUALITY_DIMENSION_SPECS
                .iter()
                .map(|spec| spec.key)
                .collect::<Vec<_>>(),
            [
                "readability",
                "correctness_risk",
                "test_coverage",
                "security"
            ]
        );
        assert!(
            (QUALITY_DIMENSION_SPECS
                .iter()
                .map(|spec| spec.weight)
                .sum::<f64>()
                - 1.0)
                .abs()
                < f64::EPSILON
        );
        let rubric = default_score_rubric();
        let output = output_contract();
        for spec in QUALITY_DIMENSION_SPECS {
            assert!(rubric.contains(spec.key));
            assert!(rubric.contains(spec.label));
            assert!(rubric.contains(spec.description));
            assert!(rubric.contains(&format!("{} {}%", spec.key, spec.weight * 100.0)));
            assert!(output.contains(spec.key));
        }
    }

    #[test]
    fn review_prompts_exclude_model_total_and_size_scoring() {
        for prompt in [
            default_score_rubric(),
            DEFAULT_REVIEW_PROMPT.to_string(),
            output_contract(),
            DEFAULT_REVIEWER_PERSONA.to_string(),
        ] {
            assert!(!prompt.contains("overall_score"));
            assert!(!prompt.contains("更小更聚焦"));
            assert!(!prompt.contains("酌情扣分"));
        }
    }

    #[test]
    fn retry_messages_include_previous_reply() {
        let initial = chat_messages("评审这个 PR", None);
        let initial = initial.as_array().unwrap();
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0]["role"].as_str(), Some("system"));
        assert_eq!(initial[1]["role"].as_str(), Some("user"));
        assert_eq!(initial[1]["content"].as_str(), Some("评审这个 PR"));

        let malformed = r#"{overall_score": 7.2}"#;
        let retry = chat_messages("评审这个 PR", Some(malformed));
        let retry = retry.as_array().unwrap();
        assert_eq!(retry.len(), 4);
        assert_eq!(retry[1]["content"].as_str(), Some("评审这个 PR"));
        assert_eq!(retry[2]["role"].as_str(), Some("assistant"));
        assert_eq!(retry[2]["content"].as_str(), Some(malformed));
        assert_eq!(retry[3]["role"].as_str(), Some("user"));
        assert_eq!(retry[3]["content"].as_str(), Some(RETRY_SUFFIX.trim()));
    }

    #[test]
    fn build_prompt_omitted_note() {
        let meta = PrMeta {
            repo: "o/r".into(),
            number: 1,
            title: "t".into(),
            author: "a".into(),
            url: "u".into(),
            head_sha: "head".into(),
        };
        let omitted: Vec<String> = (0..25).map(|i| format!("f{i}.rs")).collect();
        let p = build_prompt(&meta, "D", &omitted, "", None, None);
        assert!(p.contains("以下 25 个文件未包含在内（含 lock/生成文件），评审时请说明这一点"));
        assert!(p.contains("f0.rs、f1.rs"));
        assert!(p.contains("f19.rs 等")); // 只展示前 20 个
        assert!(!p.contains("f20.rs"));
    }

    fn all_dimensions(value: f64) -> Value {
        json!({
            "readability": value,
            "correctness_risk": value,
            "test_coverage": value,
            "security": value,
        })
    }

    fn review_json(dimensions: &Value) -> String {
        json!({"dimensions": dimensions}).to_string()
    }

    #[test]
    fn parse_review_json_plain() {
        let v = parse_review_json(
            r#"{"dimensions": {"readability": 8, "correctness_risk": 9, "test_coverage": 6, "security": 9}, "summary": "好", "flagged_files": [{"path": "a.rs", "issue": "x"}]}"#,
        )
        .unwrap();
        assert_eq!(v["score"].as_f64(), Some(8.2));
        assert_eq!(v["dimensions"]["readability"].as_i64(), Some(8));
        assert_eq!(v["summary"].as_str(), Some("好"));
        assert_eq!(v["flagged_files"][0]["path"].as_str(), Some("a.rs"));
    }

    #[test]
    fn overall_score_uses_fixed_weights_and_one_decimal() {
        for spec in QUALITY_DIMENSION_SPECS {
            let mut dimensions = all_dimensions(0.0);
            dimensions[spec.key] = json!(MAX_QUALITY_SCORE);
            assert_eq!(
                calculate_overall_score(&dimensions),
                Some(spec.weight * MAX_QUALITY_SCORE),
                "{} 的权重不正确",
                spec.key
            );
        }
        assert_eq!(
            calculate_overall_score(&all_dimensions(MAX_QUALITY_SCORE)),
            Some(MAX_QUALITY_SCORE)
        );

        let v = parse_review_json(
            r#"{"overall_score": "忽略模型总分", "dimensions": {"readability": 7.3, "correctness_risk": 8.2, "test_coverage": 6.1, "security": 9.4}}"#,
        )
        .unwrap();
        assert_eq!(v["score"].as_f64(), Some(7.8));
    }

    #[test]
    fn high_quality_uses_shared_threshold() {
        assert!(!is_high_quality(HIGH_QUALITY_THRESHOLD - 0.1));
        assert!(is_high_quality(HIGH_QUALITY_THRESHOLD));
        assert!(is_high_quality(MAX_QUALITY_SCORE));
        assert!(!is_high_quality(f64::NAN));
    }

    #[test]
    fn parse_review_json_fenced_and_noisy() {
        let raw = format!(
            "前言\n```json\n{}\n```\n后语",
            review_json(&all_dimensions(7.0))
        );
        let v = parse_review_json(&raw).unwrap();
        assert_eq!(v["score"].as_f64(), Some(7.0));
        assert_eq!(v["dimensions"], all_dimensions(7.0));
        assert_eq!(v["flagged_files"], json!([]));

        let raw = format!("结果是 {} 完", review_json(&all_dimensions(6.0)));
        let v = parse_review_json(&raw).unwrap();
        assert_eq!(v["score"].as_f64(), Some(6.0));
    }

    #[test]
    fn parse_review_json_failures() {
        assert!(parse_review_json("").is_none());
        assert!(parse_review_json("没有 JSON").is_none());
        assert!(parse_review_json("{}").is_none()); // 缺 dimensions
        assert!(parse_review_json("{\"dimensions\": {}}").is_none()); // 四维为空
        assert!(parse_review_json("{\"dimensions\": []}").is_none()); // 非对象
        assert!(parse_review_json("[1,2]").is_none()); // 非对象
        assert!(parse_review_json("{\"dimensions\": {").is_none()); // 截断 JSON
    }

    #[test]
    fn parse_review_json_requires_every_dimension() {
        for spec in QUALITY_DIMENSION_SPECS {
            let mut dimensions = all_dimensions(8.0);
            dimensions.as_object_mut().unwrap().remove(spec.key);
            assert!(
                parse_review_json(&review_json(&dimensions)).is_none(),
                "缺少 {} 时应解析失败",
                spec.key
            );
        }
    }

    #[test]
    fn parse_review_json_rejects_extra_dimensions() {
        for extra in ["performance", "overall_score", "Readability"] {
            let mut dimensions = all_dimensions(8.0);
            dimensions[extra] = json!(8);
            assert_eq!(calculate_overall_score(&dimensions), None);
            assert!(
                parse_review_json(&review_json(&dimensions)).is_none(),
                "额外维度 {extra} 应解析失败"
            );
        }
    }

    #[test]
    fn parse_review_json_rejects_out_of_range_dimensions() {
        for spec in QUALITY_DIMENSION_SPECS {
            for value in [MIN_QUALITY_SCORE - 0.1, MAX_QUALITY_SCORE + 0.1] {
                let mut dimensions = all_dimensions(8.0);
                dimensions[spec.key] = json!(value);
                assert!(
                    parse_review_json(&review_json(&dimensions)).is_none(),
                    "{}={value} 越界时应解析失败",
                    spec.key
                );
            }
        }
    }

    #[test]
    fn parse_review_json_rejects_non_numeric_and_non_finite_dimensions() {
        for value in [json!("8"), json!(null), json!(true), json!([8])] {
            let mut dimensions = all_dimensions(8.0);
            dimensions["readability"] = value;
            assert!(parse_review_json(&review_json(&dimensions)).is_none());
        }
        for literal in ["NaN", "Infinity", "-Infinity", "1e400"] {
            let raw = format!(
                r#"{{"dimensions":{{"readability":{literal},"correctness_risk":8,"test_coverage":8,"security":8}}}}"#
            );
            assert!(parse_review_json(&raw).is_none(), "{literal} 应解析失败");
        }
    }

    #[test]
    fn parse_review_json_flagged_files_normalized() {
        let v = parse_review_json(
            r#"{"dimensions": {"readability": 5, "correctness_risk": 5, "test_coverage": 5, "security": 5}, "flagged_files": [{"path": "a.rs", "issue": "i"}, "junk", {"path": "b.rs"}]}"#,
        )
        .unwrap();
        let flagged = v["flagged_files"].as_array().unwrap();
        assert_eq!(flagged.len(), 2); // 非对象项被丢弃
        assert_eq!(flagged[1]["path"].as_str(), Some("b.rs"));
        assert_eq!(flagged[1]["issue"].as_str(), Some(""));
    }

    #[test]
    fn diff_line_stats_counts() {
        // 完整 diff：+fn b() / +new / +y = 3 增，-old / -x = 2 删
        let (adds, dels) = diff_line_stats(SAMPLE_DIFF);
        assert_eq!(adds, 3);
        assert_eq!(dels, 2);
        // 过滤后只剩 src/a.rs
        let (filtered, _, _) = filter_diff(SAMPLE_DIFF, 30, 60000);
        let (adds, dels) = diff_line_stats(&filtered);
        assert_eq!(adds, 1);
        assert_eq!(dels, 0);
    }

    #[test]
    fn diff_line_stats_matches_files_and_list() {
        let diff = "\
diff --git a/x.rs b/x.rs
index 111..222 100644
--- a/x.rs
+++ b/x.rs
@@ -1,2 +1,2 @@
-old
+new
---old
+++new
";
        let expected = crate::diffview::DiffStats { adds: 2, dels: 2 };
        let files = crate::diffview::parse_files(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].stats, expected);
        assert_eq!(crate::diffview::diff_stats(diff), expected);
        assert_eq!(
            diff_line_stats(diff),
            (expected.adds as i64, expected.dels as i64)
        );
    }
}
