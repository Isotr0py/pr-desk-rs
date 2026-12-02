//! pr-desk-rs 库：本地 SQLite、GitHub 拉取、同步引擎、diff 解析、行分组。
//! UI 无关的纯逻辑都在库里（可用 `cargo test --lib` 单独测试，不编译 egui UI）。

pub mod agent_review;
pub mod circle_crop;
pub mod config;
pub mod db;
pub mod diffview;
pub mod github;
pub mod i18n;
pub mod importance;
pub mod importance_llm;
pub mod ocr;
pub mod review_view;
pub mod reviewer;
pub mod selection;
pub mod sync;
pub mod workbench;

/// exe 所在目录（便携应用锚点）；取不到 exe 路径时回退当前目录。
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// 由 exe 目录推导数据目录；抽出来便于测试注入路径，不碰真实 exe 目录。
fn data_dir_from(exe_dir: &std::path::Path) -> std::path::PathBuf {
    exe_dir.join("data")
}

/// 数据目录锚定到 exe 旁（`exe_dir()/data`），防止 cwd 不同时读到另一份数据。
pub fn exe_data_dir() -> std::path::PathBuf {
    data_dir_from(&exe_dir())
}

/// 数据目录覆盖：默认 exe 旁 data/（便携应用惯例）；启动时可经 `set_data_dir`
/// 锚定到 config.toml 所在目录——开发期从仓库根跑 exe 时，cargo clean 清 target/
/// 不会连数据库一起删掉（真实教训）。
static DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_data_dir(dir: std::path::PathBuf) {
    let _ = DATA_DIR.set(dir);
}

pub fn data_dir() -> std::path::PathBuf {
    DATA_DIR.get().cloned().unwrap_or_else(exe_data_dir)
}

/// 统一 reqwest ClientBuilder 构造：user_agent + 超时 + 可选代理。
/// reqwest 是精简引入（没开 system-proxy），系统代理/HTTP_PROXY 等环境变量一律不生效，
/// 只认配置里的显式 proxy 字段：非空时走该代理（http:// 或 socks5://），空 = 直连。
/// 代理地址非法时返回带中文说明的错误（调用方按各自降级策略处理）。
pub fn http_client_builder(
    proxy: &str,
    timeout: std::time::Duration,
) -> anyhow::Result<reqwest::ClientBuilder> {
    let mut b = reqwest::Client::builder()
        .user_agent("pr-desk-rs")
        .timeout(timeout);
    let proxy = proxy.trim();
    if !proxy.is_empty() {
        // 先查 scheme 再交给 reqwest 解析：无 scheme（如 127.0.0.1:7890）或非常见 scheme
        // 时 reqwest 的报错不直观，这里直接给出格式要求
        let scheme_ok = proxy.starts_with("http://")
            || proxy.starts_with("https://")
            || proxy.starts_with("socks5://")
            || proxy.starts_with("socks5h://");
        anyhow::ensure!(
            scheme_ok,
            "代理地址格式无效（需形如 http://host:port 或 socks5://host:port）"
        );
        let p = reqwest::Proxy::all(proxy).map_err(|_| {
            anyhow::anyhow!("代理地址解析失败（需形如 http://host:port 或 socks5://host:port）")
        })?;
        b = b.proxy(p);
    }
    Ok(b)
}

/// 统一 reqwest Client 构造（http_client_builder 的便捷封装）。
pub fn http_client(proxy: &str, timeout: std::time::Duration) -> anyhow::Result<reqwest::Client> {
    Ok(http_client_builder(proxy, timeout)?.build()?)
}

/// 行分组结果。key 是稳定的组标识（"pinned"/"board"/"needs-review"/"reviewed"/
/// "rejected"/"closed"），不随语言/文案变化——UI 层的折叠状态恢复与图标映射按 key 消费；
/// title 仅用于显示（经 i18n 随语言切换，不含数量，数量徽章由 UI 层用组头行的 gcount 画）。
pub struct GroupSection {
    pub key: &'static str,
    pub title: String,
    pub idxs: Vec<usize>,
}

/// 高分快筛只有关闭和 reviewer 统一阈值两态；NULL/0 分都不属于高分。
pub fn passes_high_quality_filter(score: Option<f64>, min_score: f32) -> bool {
    min_score <= 0.0 || score.is_some_and(reviewer::is_high_quality)
}

/// 行数据 → 分组。分区顺序固定：Pinned → 看板 → 待评审 → 已评审 → 不采纳 → 已合入/已关闭；
/// 行只出现在一个组里；pinned 独立成组（不再出现在其状态组）。空组不返回。
/// sort_col / sort_asc：组内排序（Excel 式点列标题）。sort_col="upd"（默认）=
/// updated_at 降序；所有列在主值相同时统一按 repo 升序、number 升序打破平局。
/// lang："zh"/"en"，组标题文案经 i18n::tr 取对应语言（key 不受影响）。
pub fn build_sections(
    rows: &[serde_json::Value],
    lang: &str,
    sort_col: &str,
    sort_asc: bool,
) -> Vec<GroupSection> {
    let mut out: Vec<GroupSection> = Vec::new();
    let mut emit = |key: &'static str,
                    title_key: &str,
                    pred: &dyn Fn(&serde_json::Value) -> bool| {
        let mut idx: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| pred(r))
            .map(|(i, _)| i)
            .collect();
        idx.sort_by(|&a, &b| compare_rows_with_identity(&rows[a], &rows[b], sort_col, sort_asc));
        if !idx.is_empty() {
            out.push(GroupSection {
                key,
                title: i18n::tr(lang, title_key).to_string(),
                idxs: idx,
            });
        }
    };
    // 组标题纯文本（图标由 UI 层按 PrGroup.key 画 SVG；📌 等字形在部分字体下会豆腐块）
    emit("pinned", "section_pinned", &|r| {
        r["pinned"].as_i64() == Some(1)
    });
    emit("board", "section_board", &|r| {
        r["pinned"].as_i64() != Some(1) && r["on_board"].as_i64() == Some(1)
    });
    emit("needs-review", "section_pending", &|r| {
        r["pinned"].as_i64() != Some(1)
            && r["on_board"].as_i64() != Some(1)
            && r["status"].as_str() == Some("pending")
    });
    emit("reviewed", "section_reviewed", &|r| {
        r["pinned"].as_i64() != Some(1)
            && r["on_board"].as_i64() != Some(1)
            && matches!(r["status"].as_str(), Some("reviewed") | Some("failed"))
    });
    emit("rejected", "section_rejected", &|r| {
        r["pinned"].as_i64() != Some(1)
            && r["on_board"].as_i64() != Some(1)
            && r["status"].as_str() == Some("rejected")
    });
    emit("closed", "section_closed", &|r| {
        r["pinned"].as_i64() != Some(1)
            && r["on_board"].as_i64() != Some(1)
            && matches!(r["status"].as_str(), Some("merged") | Some("closed"))
    });
    out
}

pub fn compare_rows_with_identity(
    a: &serde_json::Value,
    b: &serde_json::Value,
    col: &str,
    sort_asc: bool,
) -> std::cmp::Ordering {
    compare_rows(a, b, col, sort_asc).then_with(|| row_identity_cmp(a, b))
}

fn row_identity_cmp(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
    str_of(a, "repo")
        .cmp(&str_of(b, "repo"))
        .then_with(|| num(a, "number").cmp(&num(b, "number")))
}

pub type RowComparator = fn(&serde_json::Value, &serde_json::Value, bool) -> std::cmp::Ordering;

/// 列排序规格：比较器与首次点击方向放在一起，避免表头另维护列名白名单。
pub struct ColSortSpec {
    pub id: &'static str,
    pub compare: RowComparator,
    pub default_asc: bool,
}

fn directed(ordering: std::cmp::Ordering, sort_asc: bool) -> std::cmp::Ordering {
    if sort_asc {
        ordering
    } else {
        ordering.reverse()
    }
}

fn str_of(r: &serde_json::Value, key: &str) -> String {
    r[key].as_str().unwrap_or("").to_lowercase()
}

fn num(r: &serde_json::Value, key: &str) -> i64 {
    r[key].as_i64().unwrap_or(0)
}

fn text_cmp(
    a: &serde_json::Value,
    b: &serde_json::Value,
    sort_asc: bool,
    key: &str,
) -> std::cmp::Ordering {
    directed(str_of(a, key).cmp(&str_of(b, key)), sort_asc)
}

fn num_cmp(
    a: &serde_json::Value,
    b: &serde_json::Value,
    sort_asc: bool,
    key: &str,
) -> std::cmp::Ordering {
    directed(num(a, key).cmp(&num(b, key)), sort_asc)
}

fn priority_cmp(
    a: &serde_json::Value,
    b: &serde_json::Value,
    sort_asc: bool,
) -> std::cmp::Ordering {
    num_cmp(a, b, sort_asc, "priority")
}

fn number_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    num_cmp(a, b, sort_asc, "number")
}

fn title_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    text_cmp(a, b, sort_asc, "title")
}

fn author_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    text_cmp(a, b, sort_asc, "author")
}

fn assignee_key(r: &serde_json::Value) -> String {
    match &r["assignees"] {
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str())
            .collect::<Vec<_>>()
            .join(",")
            .to_lowercase(),
        serde_json::Value::String(s) => serde_json::from_str::<Vec<String>>(s)
            .unwrap_or_default()
            .join(",")
            .to_lowercase(),
        _ => String::new(),
    }
}

fn assignees_cmp(
    a: &serde_json::Value,
    b: &serde_json::Value,
    sort_asc: bool,
) -> std::cmp::Ordering {
    directed(assignee_key(a).cmp(&assignee_key(b)), sort_asc)
}

fn turn_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    text_cmp(a, b, sort_asc, "turn")
}

fn review_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    text_cmp(a, b, sort_asc, "review_decision")
}

/// CI：failure < pending < 无/其它 < success（升序 = 失败在前）。
fn ci_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    let rank = |r: &serde_json::Value| match r["ci_status"].as_str().unwrap_or("") {
        "failure" => 0,
        "pending" => 1,
        "success" => 3,
        _ => 2,
    };
    directed(rank(a).cmp(&rank(b)), sort_asc)
}

/// Size：XS < S < M < L < XL。
fn size_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    let rank = |r: &serde_json::Value| match r["size_label"].as_str().unwrap_or("") {
        "XS" => 0,
        "S" => 1,
        "M" => 2,
        "L" => 3,
        "XL" => 4,
        _ => 2,
    };
    directed(rank(a).cmp(&rank(b)), sort_asc)
}

fn changes_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    let ca = num(a, "additions") + num(a, "deletions");
    let cb = num(b, "additions") + num(b, "deletions");
    directed(ca.cmp(&cb), sort_asc)
}

/// 可选分数只反转有效值之间的大小关系，NULL 在升序和降序中都保持最后。
fn optional_score_cmp(a: Option<f64>, b: Option<f64>, sort_asc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => directed(a.partial_cmp(&b).unwrap_or(Ordering::Equal), sort_asc),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn importance_cmp(
    a: &serde_json::Value,
    b: &serde_json::Value,
    sort_asc: bool,
) -> std::cmp::Ordering {
    optional_score_cmp(
        a["importance_score"].as_f64(),
        b["importance_score"].as_f64(),
        sort_asc,
    )
}

fn quality_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    optional_score_cmp(a["score"].as_f64(), b["score"].as_f64(), sort_asc)
}

/// updated_at 是 ISO8601 字符串，字典序即时间序。
fn updated_cmp(a: &serde_json::Value, b: &serde_json::Value, sort_asc: bool) -> std::cmp::Ordering {
    text_cmp(a, b, sort_asc, "updated_at")
}

pub const COL_SORT_SPECS: &[ColSortSpec] = &[
    ColSortSpec {
        id: "priority",
        compare: priority_cmp,
        default_asc: false,
    },
    ColSortSpec {
        id: "num",
        compare: number_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "title",
        compare: title_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "author",
        compare: author_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "assignees",
        compare: assignees_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "turn",
        compare: turn_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "review",
        compare: review_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "ci",
        compare: ci_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "size",
        compare: size_cmp,
        default_asc: true,
    },
    ColSortSpec {
        id: "changes",
        compare: changes_cmp,
        default_asc: false,
    },
    ColSortSpec {
        id: "importance",
        compare: importance_cmp,
        default_asc: false,
    },
    ColSortSpec {
        id: "score",
        compare: quality_cmp,
        default_asc: false,
    },
    ColSortSpec {
        id: "upd",
        compare: updated_cmp,
        default_asc: false,
    },
];

pub fn col_sort_spec(id: &str) -> Option<&'static ColSortSpec> {
    COL_SORT_SPECS.iter().find(|spec| spec.id == id)
}

pub fn next_sort_direction(current_col: &str, current_asc: bool, next: &ColSortSpec) -> bool {
    if current_col == next.id {
        !current_asc
    } else {
        next.default_asc
    }
}

/// 未知列回退 updated_at。
pub fn compare_rows(
    a: &serde_json::Value,
    b: &serde_json::Value,
    col: &str,
    sort_asc: bool,
) -> std::cmp::Ordering {
    if let Some(spec) = col_sort_spec(col) {
        (spec.compare)(a, b, sort_asc)
    } else {
        updated_cmp(a, b, sort_asc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: i64, pinned: i64, on_board: i64, status: &str) -> serde_json::Value {
        serde_json::json!({
            "repo": "o/r", "number": n, "title": format!("t{n}"), "author": "a",
            "pinned": pinned, "on_board": on_board, "status": status,
        })
    }

    #[test]
    fn data_dir_from_joins_under_injected_dir() {
        assert_eq!(
            data_dir_from(std::path::Path::new("C:/fake/exe-dir")),
            std::path::Path::new("C:/fake/exe-dir").join("data")
        );
        assert_eq!(
            data_dir_from(std::path::Path::new(".")),
            std::path::PathBuf::from("./data")
        );
    }

    #[test]
    fn sections_grouping() {
        let rows = vec![
            row(1, 1, 0, "pending"),  // pinned
            row(2, 0, 1, "pending"),  // board
            row(3, 0, 0, "pending"),  // 待评审
            row(4, 0, 0, "reviewed"), // 已评审
        ];
        let sections = build_sections(&rows, "zh", "upd", false);
        assert_eq!(sections.len(), 4);
        // key 稳定不随语言变；title 仅用于显示
        assert_eq!(sections[0].key, "pinned");
        assert!(sections[0].title.contains("Pinned") && sections[0].idxs == vec![0]);
        assert_eq!(sections[1].key, "board");
        assert!(sections[1].title.contains("看板") && sections[1].idxs == vec![1]);
        assert_eq!(sections[2].key, "needs-review");
        assert!(sections[2].title.contains("待评审") && sections[2].idxs == vec![2]);
        assert_eq!(sections[3].key, "reviewed");
        assert!(sections[3].title.contains("已评审") && sections[3].idxs == vec![3]);
        // 英文：组标题随语言切换，key 不变（数量徽章由 UI 层画，标题不含计数）
        let sections = build_sections(&rows, "en", "upd", false);
        assert_eq!(sections.len(), 4);
        assert_eq!(sections[1].key, "board");
        assert_eq!(sections[1].title, "Board");
        assert_eq!(sections[2].key, "needs-review");
        assert_eq!(sections[2].title, "To Review");
    }

    #[test]
    fn importance_sort_keeps_missing_last() {
        let mut low = row(1, 0, 0, "pending");
        low["importance_score"] = serde_json::json!(2.0);
        let mut high = row(2, 0, 0, "pending");
        high["importance_score"] = serde_json::json!(8.0);
        let mut missing = row(3, 0, 0, "pending");
        missing["importance_score"] = serde_json::Value::Null;

        let rows = vec![missing, high, low];
        for (sort_asc, expected) in [(true, vec![2, 1, 0]), (false, vec![1, 2, 0])] {
            let sections = build_sections(&rows, "zh", "importance", sort_asc);
            assert_eq!(sections[0].idxs, expected);
        }
    }

    #[test]
    fn quality_sort_distinguishes_zero_from_missing_in_both_directions() {
        let mut zero = row(1, 0, 0, "pending");
        zero["score"] = serde_json::json!(0.0);
        let mut high = row(2, 0, 0, "pending");
        high["score"] = serde_json::json!(9.0);
        let mut low = row(3, 0, 0, "pending");
        low["score"] = serde_json::json!(1.0);
        let mut missing = row(4, 0, 0, "pending");
        missing["score"] = serde_json::Value::Null;

        let rows = vec![missing, zero, high, low];
        for (sort_asc, expected) in [(true, vec![1, 3, 2, 0]), (false, vec![2, 3, 1, 0])] {
            let sections = build_sections(&rows, "zh", "score", sort_asc);
            assert_eq!(sections[0].idxs, expected);
        }
    }

    #[test]
    fn high_quality_filter_uses_reviewer_threshold_and_excludes_missing() {
        let threshold = reviewer::HIGH_QUALITY_THRESHOLD as f32;
        assert!(passes_high_quality_filter(None, 0.0));
        assert!(!passes_high_quality_filter(None, threshold));
        assert!(!passes_high_quality_filter(Some(0.0), threshold));
        assert!(!passes_high_quality_filter(
            Some(reviewer::HIGH_QUALITY_THRESHOLD - 0.1),
            threshold
        ));
        assert!(passes_high_quality_filter(
            Some(reviewer::HIGH_QUALITY_THRESHOLD),
            threshold
        ));
    }

    #[test]
    fn sections_empty_hidden() {
        let rows = vec![row(1, 0, 0, "pending")];
        let sections = build_sections(&rows, "zh", "upd", false);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].key, "needs-review");
        assert!(sections[0].title.contains("待评审"));
    }

    #[test]
    fn sections_pinned_exclusive() {
        // pinned 的行不再出现在其状态组
        let rows = vec![row(1, 1, 1, "pending")];
        let sections = build_sections(&rows, "zh", "upd", false);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].key, "pinned");
        assert!(sections[0].title.contains("Pinned"));
    }

    #[test]
    fn assignee_sort_supports_both_json_shapes() {
        let alice_array = serde_json::json!({"assignees": ["Alice"]});
        let bob_string = serde_json::json!({"assignees": "[\"bob\"]"});
        let nobody = serde_json::json!({});
        assert!(compare_rows(&alice_array, &bob_string, "assignees", true).is_lt());
        assert!(compare_rows(&bob_string, &alice_array, "assignees", true).is_gt());
        assert!(compare_rows(&nobody, &alice_array, "assignees", true).is_lt());
    }

    #[test]
    fn invalid_proxy_errors_never_expose_userinfo() {
        for proxy in [
            "private-user:private-password@127.0.0.1:7890",
            "http://private-user:private-password@[::1",
        ] {
            let error = http_client_builder(proxy, std::time::Duration::from_secs(1))
                .err()
                .expect("非法代理必须返回错误");
            for output in [error.to_string(), format!("{error:?}")] {
                assert!(!output.contains("private-user"), "{output}");
                assert!(!output.contains("private-password"), "{output}");
            }
        }
    }
}
