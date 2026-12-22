//! 配置：config.toml（服务器地址、sync_token、GitHub token、repos、轮询间隔）。
//! 首启生成模板；设置页保存后经 save() 写回（逐行替换，尽力保留注释）。
//! GitHub token 优先级：环境变量 GITHUB_TOKEN > config.toml。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const DEFAULT_LLM_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_POLL_INTERVAL_MIN: u64 = 5;
pub const POLL_INTERVAL_MIN: u64 = 1;
pub const POLL_INTERVAL_MAX: u64 = 120;

pub fn normalize_llm_base_url(value: &str) -> String {
    let value = value.trim().trim_end_matches('/');
    if value.is_empty() {
        DEFAULT_LLM_BASE_URL.into()
    } else {
        value.into()
    }
}

pub fn normalize_poll_interval_min(value: impl Into<i128>) -> u64 {
    value
        .into()
        .clamp(POLL_INTERVAL_MIN as i128, POLL_INTERVAL_MAX as i128) as u64
}

/// 校验并规范化远程 GUI 后端地址，只接受不带连接参数信息的 HTTP(S) 根地址。
pub fn normalize_remote_backend_url(value: &str) -> Result<String> {
    let value = value.trim();
    let Some((scheme, remainder)) = value.split_once("://") else {
        anyhow::bail!("remote backend URL must use an absolute HTTP(S) URL");
    };
    anyhow::ensure!(
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"),
        "remote backend URL must use HTTP(S)"
    );
    let authority_end = remainder
        .find(['/', '\\', '?', '#'])
        .unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    anyhow::ensure!(
        !authority.contains('@'),
        "remote backend URL must not contain userinfo"
    );
    anyhow::ensure!(
        !authority.ends_with(':'),
        "remote backend URL contains an invalid port"
    );
    let suffix = &remainder[authority_end..];
    anyhow::ensure!(
        suffix.is_empty() || suffix == "/",
        "remote backend URL must use the root path without query or fragment"
    );

    let url = reqwest::Url::parse(value).context("invalid remote backend URL")?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "remote backend URL must use HTTP(S) and include a host"
    );
    anyhow::ensure!(
        url.path() == "/" && url.query().is_none() && url.fragment().is_none(),
        "remote backend URL must use the root path without query or fragment"
    );
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "remote backend URL must not contain userinfo"
    );
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// 远程后端与 Web 访问令牌共用的长度约束；Rust 字符串 len 即为 UTF-8 字节数。
pub fn validate_remote_backend_token(token: &str) -> Result<()> {
    anyhow::ensure!(
        token.len() >= 32,
        "remote backend token must contain at least 32 bytes"
    );
    anyhow::ensure!(
        token.len() <= 4096,
        "remote backend token is unreasonably large"
    );
    Ok(())
}

const TEMPLATE: &str = r#"# PR Desk 桌面端配置（也可在应用内 ⚙ 设置页修改，保存后即时生效）
# GUI 后端模式：local（本地完整功能）/ remote（连接远程 GUI 后端）
backend_mode = "local"
# 远程 GUI 后端 HTTP(S) 根地址与访问令牌（仅 remote 模式使用；令牌长度 32-4096 字节）
# remote_backend_name 选择当前服务器；remote_backend.<name>.url/token 保存服务器列表
remote_backend_name = ""
remote_backend_url = ""
remote_backend_token = ""
# AstrBot 服务器地址（插件 web API 挂载于 /api/v1/plugins/extensions/astrbot_plugin_github_pr_review）
server_url = "http://127.0.0.1:6185"
# 插件配置里的 sync_token（留空 = 同步关闭，仅本地浏览 GitHub 数据）
sync_token = ""
# AstrBot 面板的 API Key（新版 AstrBot 对插件 API 路由强制鉴权；在 AstrBot「API 密钥」管理页创建）
astrbot_api_key = ""
# GitHub token（明文本地存储自用；环境变量 GITHUB_TOKEN 优先级更高）
github_token = ""
# HTTP/SOCKS5 代理（仅作用于 GitHub / LLM 请求；同步服务器通常本地/内网，始终直连）
# 形如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7890；留空 = 直连
proxy = ""
# 关注的仓库（拉取 open PR 列表）
repos = ["owner/repo"]
# 轮询/自动同步间隔（分钟）
poll_interval_min = 5
# 界面主题：light / dark / glass-light / glass-dark
theme = "light"
# Glass 背景壁纸（空 = 不启用；相对路径锚定 data 目录）与不透明度（0.0-1.0）
glass_wallpaper_path = ""
glass_wallpaper_opacity = 1.0
# 界面语言：zh 或 en
language = "zh"
# 界面字号档位：0.9（小）/ 1.0（标准）/ 1.15（大）
font_scale = 1.0
# 渲染器：""（默认 femtovg-wgpu GPU 渲染）/ "software"（CPU 渲染，集显卡顿可试，支持局部重绘）/ "femtovg"
renderer = ""
# 本地 LLM 预评审（OpenAI 兼容 API；llm_api_key 留空时可用环境变量 LLM_API_KEY）
llm_base_url = "https://api.openai.com/v1"
llm_api_key = ""
llm_model = ""
# open-code-review CLI 路径（行级评论评审引擎；留空或 "ocr" = 自动查找：优先随包 bin/ 目录，其次 PATH）
ocr_path = "ocr"
# 预评审并发数（1-16；每个 PR 评审 = 评分 + OCR 多次 LLM 调用，配额紧张时调低）
review_concurrency = 16
# PR 入库时自动评审：新入库 PR 自动执行预评审，会消耗 LLM/OCR 配额
auto_review_on_insert = false
# 已建立 Kimi 深审的 PR 出现新 head / CI 变化时自动复审（会消耗 Kimi 额度）
auto_agent_rereview = false
# 后台 Kimi 深审并发数（1-4，独立于普通预评审）
agent_review_concurrency = 2
# Kimi CLI 路径（深审和内嵌会话共用；默认自动查找随包 bin、PATH 和 ~/.kimi-code/bin）
kimi_cli_path = "kimi"
# Kimi CLI 工作区根目录（空 = data/kimi-workspaces；相对路径也锚定 data 目录）
kimi_workspace_root = ""
# 桌面内嵌 Web UI（默认不自动启动；在 设置 > Web UI 中显式启动/停止）
web_bind = "127.0.0.1"
web_port = 8787
# Web 访问令牌（明文本地存储；留空时启动界面会安全生成 32 字节随机令牌）
web_token = ""
# 浏览器 Kimi 终端（等同远程命令执行，仅建议在 Tailscale 内按需开启）
web_kimi_enabled = false
# 多数据源：active_profile 选择当前数据源（"local" = 本地库 / "default" = 顶层键 / 自定义档案名）
# 自定义远程档案三段式（name 仅允许 a-z0-9_-）：
# profile.<name>.server_url / profile.<name>.sync_token / profile.<name>.api_key
# 窗口/面板几何记忆（退出时自动写回；删除 = 下次用默认尺寸）：
# window_width = 1280
# window_height = 760
# panel_width = 420
"#;

/// 一个远程 GUI 后端服务器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBackend {
    pub name: String,
    pub url: String,
    pub token: String,
}

/// 一个远程数据源档案（AstrBot 插件服务器连接参数）。
/// 名为 "default" 的档案不单独落盘——它是顶层 server_url/sync_token/astrbot_api_key 的映射。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub server_url: String,
    pub sync_token: String,
    pub api_key: String,
}

/// 档案名字符合法性：非空、≤64 字符、仅 a-z 0-9 _ -（防路径穿越，兼作 profile.* 键解析约束）。
pub fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// 保留档案名：local（本地模式）与 default（顶层键映射）不可用作自定义档案。
pub fn is_reserved_profile_name(name: &str) -> bool {
    name == "local" || name == "default"
}

#[derive(Debug, Clone)]
pub struct Config {
    /// GUI 后端："local" = 本地完整功能；"remote" = 仅连接远程 GUI 后端
    pub backend_mode: String,
    /// 当前远程 GUI 后端的根地址与访问令牌；连接层负责校验，空值不在加载时触发回退
    pub remote_backend_url: String,
    pub remote_backend_token: String,
    pub remote_backends: Vec<RemoteBackend>,
    pub remote_backend_name: String,
    pub server_url: String,
    pub sync_token: String,
    /// AstrBot 面板 API Key（新版 AstrBot 对 /api 路由强制鉴权；空 = 不发送）
    pub astrbot_api_key: String,
    pub github_token: Option<String>,
    /// HTTP/SOCKS5 代理（空 = 直连；仅 GitHub / LLM 请求走代理，同步服务器始终直连）
    pub proxy: String,
    pub repos: Vec<String>,
    pub poll_interval_min: u64,
    /// 界面主题："light" | "dark" | "glass-light" | "glass-dark"
    pub theme: String,
    /// Glass 背景壁纸路径（空 = 不启用，相对路径锚定 data_dir）
    pub glass_wallpaper_path: String,
    /// Glass 背景壁纸不透明度（0.0-1.0）
    pub glass_wallpaper_opacity: f32,
    /// 界面语言："zh" | "en"
    pub language: String,
    /// 字号档位系数：0.9 小 / 1.0 标准 / 1.15 大（解析时取最近档）
    pub font_scale: f32,
    /// 渲染器："" = 默认（femtovg-wgpu）；"software" = CPU 渲染（局部重绘，集显备用）；
    /// "femtovg" = 显式 GPU 渲染。非法值忽略并告警。只在启动时读取（不热生效）。
    pub renderer: String,
    /// OpenAI 兼容 API 地址（本地预评审用）
    pub llm_base_url: String,
    pub llm_api_key: Option<String>,
    /// LLM 模型名（空 = 未配置，预评审不可用）
    pub llm_model: String,
    /// ocr CLI 路径（"ocr" = 自动查找：优先随包 bin/ 目录，其次 PATH）
    pub ocr_path: String,
    /// 预评审并发数（1-16）
    pub review_concurrency: u64,
    /// 新入库 PR 自动执行预评审（消耗 LLM/OCR 配额）
    pub auto_review_on_insert: bool,
    /// 已建立 Kimi 深审的 PR 出现新 head / CI 变化时自动复审
    pub auto_agent_rereview: bool,
    /// 后台 Kimi 深审并发数（1-4）
    pub agent_review_concurrency: u64,
    /// Kimi CLI 路径（内嵌会话使用）
    pub kimi_cli_path: String,
    /// Kimi CLI 工作区根目录（空/相对路径均锚定 data_dir）
    pub kimi_workspace_root: String,
    /// 桌面内嵌 Web UI 监听地址与端口；不存在自动启动开关
    pub web_bind: String,
    pub web_port: u16,
    /// Web 访问令牌（明文本地存储；空值由启动界面安全生成）
    pub web_token: String,
    pub web_kimi_enabled: bool,
    /// 远程数据源档案列表（仅自定义档；"default" 档始终由顶层键派生，不存入此列表）
    pub profiles: Vec<Profile>,
    /// 当前数据源："local" = 本地模式；"default" = 顶层 server_url/sync_token；其它 = profiles 里的档案名
    pub active_profile: String,
    /// 窗口/详情面板几何记忆（逻辑像素；None = 未记录，用默认尺寸）
    pub window_width: Option<f64>,
    pub window_height: Option<f64>,
    pub panel_width: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend_mode: "local".into(),
            remote_backend_url: String::new(),
            remote_backend_token: String::new(),
            remote_backends: Vec::new(),
            remote_backend_name: String::new(),
            server_url: "http://127.0.0.1:6185".into(),
            sync_token: String::new(),
            astrbot_api_key: String::new(),
            github_token: None,
            proxy: String::new(),
            repos: Vec::new(),
            poll_interval_min: DEFAULT_POLL_INTERVAL_MIN,
            theme: "light".into(),
            glass_wallpaper_path: String::new(),
            glass_wallpaper_opacity: 1.0,
            language: "zh".into(),
            font_scale: 1.0,
            renderer: String::new(),
            llm_base_url: DEFAULT_LLM_BASE_URL.into(),
            llm_api_key: None,
            llm_model: String::new(),
            ocr_path: "ocr".into(),
            review_concurrency: 16,
            auto_review_on_insert: false,
            auto_agent_rereview: false,
            agent_review_concurrency: 2,
            kimi_cli_path: "kimi".into(),
            kimi_workspace_root: String::new(),
            web_bind: "127.0.0.1".into(),
            web_port: 8787,
            web_token: String::new(),
            web_kimi_enabled: false,
            profiles: Vec::new(),
            active_profile: "local".into(),
            window_width: None,
            window_height: None,
            panel_width: None,
        }
    }
}

/// 剥离引号外的行内注释（`key = "abc" # 备注` → `"abc"`；引号内的 # 不算注释）。
fn strip_inline_comment(s: &str) -> &str {
    let mut in_quote = false;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_quote => escaped = true,
            '"' => in_quote = !in_quote,
            '#' if !in_quote => return s[..i].trim_end(),
            _ => {}
        }
    }
    s
}

fn parse_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let line = line.trim();
    let rest = line.strip_prefix(key)?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    Some(strip_inline_comment(rest).trim())
}

/// 剥引号并反转义（quote() 写入的 \" 和 \\；引号外的值原样返回）。
fn unquote(s: &str) -> String {
    let t = s.trim();
    let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) else {
        return t.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                // 未知转义保留原样（宽容解析，不丢字符）
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 解析一行 `profile.<name>.<field> = value`（rest 已去掉 "profile." 前缀）。
/// 非法名字/保留名/未知字段跳过并告警，不让手写的坏行炸掉整个配置加载。
fn parse_profile_line(rest: &str, profiles: &mut Vec<Profile>) {
    let Some((name, rest)) = rest.split_once('.') else {
        return;
    };
    let Some((field, value)) = rest.split_once('=') else {
        return;
    };
    if !valid_profile_name(name) || is_reserved_profile_name(name) {
        tracing::warn!("忽略非法/保留档案名的配置行: profile.{name}.*");
        return;
    }
    let value = unquote(strip_inline_comment(value));
    let idx = match profiles.iter().position(|p| p.name == name) {
        Some(i) => i,
        None => {
            profiles.push(Profile {
                name: name.to_string(),
                server_url: String::new(),
                sync_token: String::new(),
                api_key: String::new(),
            });
            profiles.len() - 1
        }
    };
    match field.trim() {
        "server_url" => profiles[idx].server_url = value,
        "sync_token" => profiles[idx].sync_token = value,
        "api_key" => profiles[idx].api_key = value,
        other => tracing::warn!("忽略未知档案字段: profile.{name}.{other}"),
    }
}

fn parse_remote_backend_line(rest: &str, backends: &mut Vec<RemoteBackend>) {
    let Some((name, rest)) = rest.split_once('.') else {
        return;
    };
    let Some((field, value)) = rest.split_once('=') else {
        return;
    };
    if !valid_profile_name(name) {
        tracing::warn!("忽略非法远程后端名的配置行: remote_backend.{name}.*");
        return;
    }
    let field = field.trim();
    if !matches!(field, "url" | "token") {
        tracing::warn!("忽略未知远程后端字段: remote_backend.{name}.{field}");
        return;
    }
    let value = unquote(strip_inline_comment(value));
    let idx = match backends.iter().position(|backend| backend.name == name) {
        Some(i) => i,
        None => {
            backends.push(RemoteBackend {
                name: name.to_string(),
                url: String::new(),
                token: String::new(),
            });
            backends.len() - 1
        }
    };
    match field {
        "url" => backends[idx].url = value,
        "token" => backends[idx].token = value,
        _ => unreachable!(),
    }
}

fn resolve_llm_key(env: Option<String>, config: Option<String>) -> Option<String> {
    env.filter(|key| !key.is_empty())
        .or_else(|| config.filter(|key| !key.is_empty()))
}

impl Config {
    /// 读取 config.toml；不存在则生成模板并用默认值。
    /// 返回是否「未配置」（repos 为空或全是模板占位）。
    pub fn is_unconfigured(&self) -> bool {
        self.repos.is_empty() || self.repos.iter().all(|r| r == "owner/repo")
    }

    pub fn kimi_workspace_root_path(&self) -> PathBuf {
        let configured = self.kimi_workspace_root.trim();
        if configured.is_empty() {
            return crate::data_dir().join("kimi-workspaces");
        }
        let root = PathBuf::from(configured);
        if root.is_absolute() {
            root
        } else {
            crate::data_dir().join(root)
        }
    }

    pub fn glass_wallpaper_path(&self) -> Option<PathBuf> {
        let configured = self.glass_wallpaper_path.trim();
        if configured.is_empty() {
            return None;
        }
        let path = PathBuf::from(configured);
        Some(if path.is_absolute() {
            path
        } else {
            crate::data_dir().join(path)
        })
    }

    /// GitHub token：环境变量 GITHUB_TOKEN 优先于 config.toml。
    pub fn token(&self) -> Option<String> {
        std::env::var("GITHUB_TOKEN")
            .ok()
            .filter(|t| !t.is_empty())
            .or_else(|| self.github_token.clone().filter(|t| !t.is_empty()))
    }

    /// LLM API key：环境变量 LLM_API_KEY 优先于 config.toml。
    pub fn llm_key(&self) -> Option<String> {
        resolve_llm_key(std::env::var("LLM_API_KEY").ok(), self.llm_api_key.clone())
    }

    pub fn default_profile(&self) -> Profile {
        Profile {
            name: "default".into(),
            server_url: self.server_url.clone(),
            sync_token: self.sync_token.clone(),
            api_key: self.astrbot_api_key.clone(),
        }
    }

    /// 当前生效的同步档案："local" → None（本地模式）；"default" → 用顶层键构造；
    /// 其它 → profiles 查找。sync_token 为空一律视为 None（同步关闭）。
    pub fn active_sync(&self) -> Option<Profile> {
        match self.active_profile.as_str() {
            "local" => None,
            "default" => Some(self.default_profile()).filter(|p| !p.sync_token.is_empty()),
            name => self
                .profiles
                .iter()
                .find(|p| p.name == name)
                .filter(|p| !p.sync_token.is_empty())
                .cloned(),
        }
    }

    /// "default" 档案是否可用：顶层 sync_token 非空。
    pub fn has_default_profile(&self) -> bool {
        !self.sync_token.is_empty()
    }

    /// 档案是否存在（local 恒存在；default 需顶层 token；自定义查 profiles）。
    pub fn has_profile(&self, name: &str) -> bool {
        name == "local"
            || (name == "default" && self.has_default_profile())
            || self.profiles.iter().any(|p| p.name == name)
    }

    /// UI 展示名单：第一个恒为 "local"，第二个 "default"（存在的话），然后自定义名。
    pub fn profile_names(&self) -> Vec<String> {
        let mut out = vec!["local".to_string()];
        if self.has_default_profile() {
            out.push("default".into());
        }
        out.extend(
            self.profiles
                .iter()
                .filter(|p| valid_profile_name(&p.name) && !is_reserved_profile_name(&p.name))
                .map(|p| p.name.clone()),
        );
        out
    }

    pub fn upsert_remote_backend(&mut self, name: &str, url: &str, token: &str) -> Result<()> {
        anyhow::ensure!(valid_profile_name(name), "invalid remote backend name");
        let backend = RemoteBackend {
            name: name.to_string(),
            url: url.to_string(),
            token: token.to_string(),
        };
        if let Some(current) = self
            .remote_backends
            .iter_mut()
            .find(|current| current.name == name)
        {
            *current = backend;
        } else {
            self.remote_backends.push(backend);
        }
        self.remote_backend_name = name.to_string();
        self.remote_backend_url = url.to_string();
        self.remote_backend_token = token.to_string();
        Ok(())
    }

    pub fn select_remote_backend(&mut self, name: &str) -> Result<()> {
        let backend = self
            .remote_backends
            .iter()
            .find(|backend| backend.name == name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown remote backend: {name}"))?;
        self.remote_backend_name = backend.name;
        self.remote_backend_url = backend.url;
        self.remote_backend_token = backend.token;
        Ok(())
    }

    pub fn remove_remote_backend(&mut self, name: &str) -> Result<()> {
        let index = self
            .remote_backends
            .iter()
            .position(|backend| backend.name == name)
            .ok_or_else(|| anyhow::anyhow!("unknown remote backend: {name}"))?;
        self.remote_backends.remove(index);
        if self.remote_backend_name == name {
            if self.remote_backends.is_empty() {
                self.remote_backend_name.clear();
                self.remote_backend_url.clear();
                self.remote_backend_token.clear();
            } else {
                let backend =
                    self.remote_backends[index.min(self.remote_backends.len() - 1)].clone();
                self.remote_backend_name = backend.name;
                self.remote_backend_url = backend.url;
                self.remote_backend_token = backend.token;
            }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Config> {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).ok();
            }
            fs::write(path, TEMPLATE).context("写入 config.toml 模板失败")?;
            tracing::info!("已生成配置模板 {:?}，请在应用内设置页填写", path);
            return Ok(Config::default());
        }
        let text = fs::read_to_string(path).context("读取 config.toml 失败")?;
        let mut cfg = Config::default();
        let mut active: Option<String> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // 自定义档案：profile.<name>.<server_url|sync_token|api_key> = "..."
            if let Some(rest) = line.strip_prefix("profile.") {
                parse_profile_line(rest, &mut cfg.profiles);
                continue;
            }
            if let Some(rest) = line.strip_prefix("remote_backend.") {
                parse_remote_backend_line(rest, &mut cfg.remote_backends);
                continue;
            }
            if let Some(v) = parse_value(line, "backend_mode") {
                let v = unquote(v);
                cfg.backend_mode = match v.as_str() {
                    "local" | "remote" => v,
                    _ => {
                        tracing::warn!("忽略非法 backend_mode 配置值，回退 local");
                        "local".into()
                    }
                };
            } else if let Some(v) = parse_value(line, "remote_backend_name") {
                cfg.remote_backend_name = unquote(v);
            } else if let Some(v) = parse_value(line, "remote_backend_url") {
                cfg.remote_backend_url = unquote(v);
            } else if let Some(v) = parse_value(line, "remote_backend_token") {
                cfg.remote_backend_token = unquote(v);
            } else if let Some(v) = parse_value(line, "server_url") {
                cfg.server_url = unquote(v);
            } else if let Some(v) = parse_value(line, "sync_token") {
                cfg.sync_token = unquote(v);
            } else if let Some(v) = parse_value(line, "astrbot_api_key") {
                cfg.astrbot_api_key = unquote(v);
            } else if let Some(v) = parse_value(line, "github_token") {
                cfg.github_token = Some(unquote(v)).filter(|t| !t.is_empty());
            } else if let Some(v) = parse_value(line, "proxy") {
                cfg.proxy = unquote(v);
            } else if let Some(v) = parse_value(line, "repos") {
                cfg.repos = v
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(',')
                    .map(|s| unquote(s.trim()))
                    .filter(|s| !s.is_empty())
                    .collect();
            } else if let Some(v) = parse_value(line, "poll_interval_min") {
                cfg.poll_interval_min = match v.trim().parse::<i128>() {
                    Ok(n) => normalize_poll_interval_min(n),
                    Err(_) => DEFAULT_POLL_INTERVAL_MIN,
                };
            } else if let Some(v) = parse_value(line, "theme") {
                // 只认四种主题，其它值（老配置、手写错误）回退默认
                let v = unquote(v);
                cfg.theme = match v.as_str() {
                    "dark" | "glass-light" | "glass-dark" => v,
                    _ => "light".into(),
                };
            } else if let Some(v) = parse_value(line, "glass_wallpaper_path") {
                cfg.glass_wallpaper_path = unquote(v);
            } else if let Some(v) = parse_value(line, "glass_wallpaper_opacity") {
                cfg.glass_wallpaper_opacity = v
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
            } else if let Some(v) = parse_value(line, "language") {
                // 只认 zh/en，其它值（老配置、手写错误）回退默认
                let v = unquote(v);
                cfg.language = if v == "en" { "en".into() } else { "zh".into() };
            } else if let Some(v) = parse_value(line, "font_scale") {
                // 取最近档：0.9 / 1.0 / 1.15；非法值回退 1.0
                let v = unquote(v);
                cfg.font_scale = match v.trim().parse::<f32>() {
                    Ok(f) if (f - 0.9).abs() < 0.05 => 0.9,
                    Ok(f) if (f - 1.15).abs() < 0.05 => 1.15,
                    _ => 1.0,
                };
            } else if let Some(v) = parse_value(line, "renderer") {
                // 只认 ""/software/femtovg，非法值忽略并告警（别因手误改变默认行为）
                let v = unquote(v);
                match v.as_str() {
                    "" | "software" | "femtovg" => cfg.renderer = v,
                    _ => tracing::warn!(
                        "忽略非法 renderer 配置值 {v:?}（合法值：\"\" / \"software\" / \"femtovg\"）"
                    ),
                }
            } else if let Some(v) = parse_value(line, "llm_base_url") {
                cfg.llm_base_url = normalize_llm_base_url(&unquote(v));
            } else if let Some(v) = parse_value(line, "llm_api_key") {
                cfg.llm_api_key = Some(unquote(v)).filter(|t| !t.is_empty());
            } else if let Some(v) = parse_value(line, "llm_model") {
                cfg.llm_model = unquote(v);
            } else if let Some(v) = parse_value(line, "ocr_path") {
                let v = unquote(v);
                if !v.is_empty() {
                    cfg.ocr_path = v;
                }
            } else if let Some(v) = parse_value(line, "review_concurrency") {
                // 1-16，超出范围回退默认 16
                cfg.review_concurrency = match v.trim().parse::<u64>() {
                    Ok(n) if (1..=16).contains(&n) => n,
                    _ => 16,
                };
            } else if let Some(v) = parse_value(line, "auto_review_on_insert") {
                cfg.auto_review_on_insert = match v.trim() {
                    "true" => true,
                    "false" => false,
                    _ => false,
                };
            } else if let Some(v) = parse_value(line, "auto_agent_rereview") {
                cfg.auto_agent_rereview = match v.trim() {
                    "true" => true,
                    "false" => false,
                    _ => false,
                };
            } else if let Some(v) = parse_value(line, "agent_review_concurrency") {
                cfg.agent_review_concurrency = match v.trim().parse::<u64>() {
                    Ok(n) if (1..=4).contains(&n) => n,
                    _ => 2,
                };
            } else if let Some(v) = parse_value(line, "kimi_cli_path") {
                let v = unquote(v);
                if !v.is_empty() {
                    cfg.kimi_cli_path = v;
                }
            } else if let Some(v) = parse_value(line, "kimi_workspace_root") {
                cfg.kimi_workspace_root = unquote(v);
            } else if let Some(v) = parse_value(line, "web_bind") {
                cfg.web_bind = unquote(v);
            } else if let Some(v) = parse_value(line, "web_port") {
                cfg.web_port = v
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .unwrap_or(8787);
            } else if let Some(v) = parse_value(line, "web_token") {
                cfg.web_token = unquote(v);
            } else if let Some(v) = parse_value(line, "web_kimi_enabled") {
                cfg.web_kimi_enabled = matches!(v.trim(), "true");
            } else if let Some(v) = parse_value(line, "active_profile") {
                active = Some(unquote(v)).filter(|s| !s.is_empty());
            } else if let Some(v) = parse_value(line, "window_width") {
                // 几何记忆：非法/非正值忽略（None = 未记录）
                cfg.window_width = v.trim().parse::<f64>().ok().filter(|n| *n > 0.0);
            } else if let Some(v) = parse_value(line, "window_height") {
                cfg.window_height = v.trim().parse::<f64>().ok().filter(|n| *n > 0.0);
            } else if let Some(v) = parse_value(line, "panel_width") {
                cfg.panel_width = v.trim().parse::<f64>().ok().filter(|n| *n > 0.0);
            }
        }
        if cfg.remote_backends.is_empty() {
            if !cfg.remote_backend_url.is_empty() || !cfg.remote_backend_token.is_empty() {
                cfg.remote_backends.push(RemoteBackend {
                    name: "default".into(),
                    url: cfg.remote_backend_url.clone(),
                    token: cfg.remote_backend_token.clone(),
                });
                cfg.remote_backend_name = "default".into();
            } else {
                cfg.remote_backend_name.clear();
            }
        } else {
            if !cfg
                .remote_backends
                .iter()
                .any(|backend| backend.name == cfg.remote_backend_name)
            {
                cfg.remote_backend_name = cfg.remote_backends[0].name.clone();
            }
            let backend = cfg
                .remote_backends
                .iter()
                .find(|backend| backend.name == cfg.remote_backend_name)
                .expect("selected remote backend exists");
            cfg.remote_backend_url = backend.url.clone();
            cfg.remote_backend_token = backend.token.clone();
        }
        // active_profile 缺省：有顶层 sync_token 的旧配置落 "default"，否则本地模式
        cfg.active_profile = match active {
            Some(name) => name,
            None => {
                if cfg.sync_token.is_empty() {
                    "local".into()
                } else {
                    "default".into()
                }
            }
        };
        Ok(cfg)
    }

    /// 写回 config.toml：逐行替换已知键的值，注释/其它行原样保留；缺键追加到末尾。
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut remote_backends = self.remote_backends.clone();
        remote_backends.retain(|backend| valid_profile_name(&backend.name));
        let remote_backend_name = if remote_backends.is_empty() {
            if !self.remote_backend_url.is_empty() || !self.remote_backend_token.is_empty() {
                remote_backends.push(RemoteBackend {
                    name: "default".into(),
                    url: self.remote_backend_url.clone(),
                    token: self.remote_backend_token.clone(),
                });
                "default".to_string()
            } else {
                String::new()
            }
        } else {
            let index = remote_backends
                .iter()
                .position(|backend| backend.name == self.remote_backend_name)
                .unwrap_or(0);
            remote_backends[index].url = self.remote_backend_url.clone();
            remote_backends[index].token = self.remote_backend_token.clone();
            remote_backends[index].name.clone()
        };
        let repos_toml = format!(
            "[{}]",
            self.repos
                .iter()
                .map(|r| quote(r))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let kv: Vec<(&str, String)> = vec![
            ("backend_mode", quote(&self.backend_mode)),
            ("remote_backend_name", quote(&remote_backend_name)),
            ("remote_backend_url", quote(&self.remote_backend_url)),
            ("remote_backend_token", quote(&self.remote_backend_token)),
            ("server_url", quote(&self.server_url)),
            ("sync_token", quote(&self.sync_token)),
            ("astrbot_api_key", quote(&self.astrbot_api_key)),
            (
                "github_token",
                quote(self.github_token.as_deref().unwrap_or("")),
            ),
            ("proxy", quote(&self.proxy)),
            ("repos", repos_toml),
            (
                "poll_interval_min",
                normalize_poll_interval_min(self.poll_interval_min).to_string(),
            ),
            ("theme", quote(&self.theme)),
            ("glass_wallpaper_path", quote(&self.glass_wallpaper_path)),
            (
                "glass_wallpaper_opacity",
                self.glass_wallpaper_opacity.to_string(),
            ),
            ("language", quote(&self.language)),
            ("font_scale", self.font_scale.to_string()),
            (
                "llm_base_url",
                quote(&normalize_llm_base_url(&self.llm_base_url)),
            ),
            (
                "llm_api_key",
                quote(self.llm_api_key.as_deref().unwrap_or("")),
            ),
            ("llm_model", quote(&self.llm_model)),
            ("ocr_path", quote(&self.ocr_path)),
            ("review_concurrency", self.review_concurrency.to_string()),
            (
                "auto_review_on_insert",
                self.auto_review_on_insert.to_string(),
            ),
            ("auto_agent_rereview", self.auto_agent_rereview.to_string()),
            (
                "agent_review_concurrency",
                self.agent_review_concurrency.to_string(),
            ),
            ("kimi_cli_path", quote(&self.kimi_cli_path)),
            ("kimi_workspace_root", quote(&self.kimi_workspace_root)),
            ("web_bind", quote(&self.web_bind)),
            ("web_port", self.web_port.to_string()),
            ("web_token", quote(&self.web_token)),
            ("web_kimi_enabled", self.web_kimi_enabled.to_string()),
            ("active_profile", quote(&self.active_profile)),
        ];
        // 几何记忆：仅在记录过时写（None 不往配置里添键）
        let mut kv = kv;
        if let Some(w) = self.window_width {
            kv.push(("window_width", w.to_string()));
        }
        if let Some(h) = self.window_height {
            kv.push(("window_height", h.to_string()));
        }
        if let Some(w) = self.panel_width {
            kv.push(("panel_width", w.to_string()));
        }

        let mut lines: Vec<String> = match fs::read_to_string(path) {
            Ok(text) => text.lines().map(|l| l.to_string()).collect(),
            Err(_) => TEMPLATE.lines().map(|l| l.to_string()).collect(),
        };
        // 档案与远程后端行全部摘除后按内存状态重写，不碰注释和其它未知行
        lines.retain(|l| {
            let t = l.trim_start();
            t.is_empty()
                || t.starts_with('#')
                || (!t.starts_with("profile.") && !t.starts_with("remote_backend."))
        });
        let mut seen = vec![false; kv.len()];
        for (i, line) in lines.iter_mut().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') || trimmed.is_empty() {
                continue;
            }
            for (k, (key, val)) in kv.iter().enumerate() {
                if trimmed.starts_with(&format!("{key}"))
                    && trimmed[key.len()..].trim_start().starts_with('=')
                {
                    *line = format!("{key} = {val}");
                    seen[k] = true;
                    break;
                }
            }
            let _ = i;
        }
        for (k, (key, val)) in kv.iter().enumerate() {
            if !seen[k] {
                lines.push(format!("{key} = {val}"));
            }
        }
        for backend in &remote_backends {
            lines.push(format!(
                "remote_backend.{}.url = {}",
                backend.name,
                quote(&backend.url)
            ));
            lines.push(format!(
                "remote_backend.{}.token = {}",
                backend.name,
                quote(&backend.token)
            ));
        }
        // 自定义档案重写到末尾（"default" 映射顶层键不落 profile.* 行；非法名防御性跳过）
        for p in &self.profiles {
            if is_reserved_profile_name(&p.name) || !valid_profile_name(&p.name) {
                continue;
            }
            lines.push(format!(
                "profile.{}.server_url = {}",
                p.name,
                quote(&p.server_url)
            ));
            lines.push(format!(
                "profile.{}.sync_token = {}",
                p.name,
                quote(&p.sync_token)
            ));
            lines.push(format!(
                "profile.{}.api_key = {}",
                p.name,
                quote(&p.api_key)
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ok();
        }
        // 先写临时文件再 rename，避免写到一半崩溃留下截断的配置（同 avatars.rs 的范式）
        let tmp = path.with_extension("part");
        fs::write(&tmp, lines.join("\n") + "\n").context("写入 config.toml 临时文件失败")?;
        fs::rename(&tmp, path).context("替换 config.toml 失败")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses_to_defaults() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-{}", std::process::id()));
        let path = dir.join("config.toml");
        // 首次：生成模板并返回默认值
        let cfg = Config::load(&path).unwrap();
        assert!(path.exists());
        assert_eq!(cfg.poll_interval_min, 5);
        assert!(cfg.repos.is_empty()); // 生成模板的路径返回默认值（模板未解析）
        assert!(!cfg.auto_review_on_insert);
        assert_eq!(cfg.backend_mode, "local");
        assert!(cfg.remote_backend_url.is_empty());
        assert!(cfg.remote_backend_token.is_empty());
        // 再次加载：解析模板内容
        let cfg2 = Config::load(&path).unwrap();
        assert_eq!(cfg2.backend_mode, "local");
        assert!(cfg2.remote_backend_url.is_empty());
        assert!(cfg2.remote_backend_token.is_empty());
        assert_eq!(cfg2.repos, vec!["owner/repo".to_string()]);
        assert_eq!(cfg2.server_url, "http://127.0.0.1:6185");
        assert_eq!(cfg2.llm_base_url, "https://api.openai.com/v1");
        assert_eq!(cfg2.llm_api_key, None);
        assert_eq!(cfg2.llm_model, "");
        assert_eq!(cfg2.ocr_path, "ocr");
        assert_eq!(cfg2.language, "zh");
        assert_eq!(cfg2.renderer, ""); // 模板默认渲染器
        assert_eq!(cfg2.proxy, ""); // 模板默认直连
        assert!(!cfg2.auto_review_on_insert);
        assert_eq!(cfg2.web_bind, "127.0.0.1");
        assert_eq!(cfg2.web_port, 8787);
        assert!(cfg2.web_token.is_empty());
        assert!(!cfg2.web_kimi_enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_backend_url_accepts_only_http_root_urls() {
        for (input, want) in [
            (
                "https://backend.example.test",
                "https://backend.example.test",
            ),
            (
                " https://backend.example.test/ ",
                "https://backend.example.test",
            ),
            (
                "HTTP://BACKEND.EXAMPLE.TEST/",
                "http://backend.example.test",
            ),
            (
                "http://backend.example.test:8080/",
                "http://backend.example.test:8080",
            ),
            ("http://192.0.2.20/", "http://192.0.2.20"),
            (
                "https://[2001:db8::20]:8443/",
                "https://[2001:db8::20]:8443",
            ),
        ] {
            assert_eq!(normalize_remote_backend_url(input).unwrap(), want);
        }

        for input in [
            "",
            "backend.example.test",
            "http:backend.example.test",
            "ftp://backend.example.test/",
            "file:///tmp/backend",
            "https:///missing-host",
            "https://user@backend.example.test/",
            "https://user:password@backend.example.test/",
            "https://@backend.example.test/",
            "https://backend.example.test/api",
            "https://backend.example.test//",
            "https://backend.example.test/./",
            "https://backend.example.test/%2e",
            "https://backend.example.test\\api",
            "https://backend.example.test/?query=value",
            "https://backend.example.test/?",
            "https://backend.example.test/#fragment",
            "https://backend.example.test/#",
            "https://backend.example.test:/",
            "https://backend.example.test:invalid/",
            "https://[2001:db8::20/",
        ] {
            assert!(
                normalize_remote_backend_url(input).is_err(),
                "should reject {input:?}"
            );
        }

        let error = normalize_remote_backend_url(
            "https://placeholder-user:placeholder-password@backend.example.test/",
        )
        .unwrap_err()
        .to_string();
        assert!(!error.contains("placeholder-user"));
        assert!(!error.contains("placeholder-password"));
    }

    #[test]
    fn remote_backend_token_validates_utf8_byte_boundaries() {
        for len in [32, 33, 4095, 4096] {
            assert!(validate_remote_backend_token(&"t".repeat(len)).is_ok());
        }
        for len in [0, 1, 31, 4097, 8192] {
            assert!(validate_remote_backend_token(&"t".repeat(len)).is_err());
        }
        assert!(validate_remote_backend_token(&"界".repeat(10)).is_err());
        assert!(validate_remote_backend_token(&"界".repeat(11)).is_ok());
    }

    #[test]
    fn backend_mode_falls_back_only_for_invalid_values() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-backend-mode-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        for (value, want) in [
            ("\"local\"", "local"),
            ("\"remote\"", "remote"),
            ("\"LOCAL\"", "local"),
            ("\"invalid\"", "local"),
            ("\"\"", "local"),
            ("remote", "remote"),
        ] {
            std::fs::write(&path, format!("backend_mode = {value}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().backend_mode, want);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_remote_without_connection_settings_does_not_fall_back() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-remote-missing-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "backend_mode = \"remote\"\n").unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.backend_mode, "remote");
        assert!(cfg.remote_backend_url.is_empty());
        assert!(cfg.remote_backend_token.is_empty());
        assert_eq!(cfg.active_profile, "local");

        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.backend_mode, "remote");
        assert!(loaded.remote_backend_url.is_empty());
        assert!(loaded.remote_backend_token.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_web_port_uses_default() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-web-port-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        for value in ["0", "-1", "65536", "invalid"] {
            std::fs::write(&path, format!("web_port = {value}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().web_port, 8787);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_review_on_insert_parses_strict_booleans() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-auto-review-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(!Config::load(&path).unwrap().auto_review_on_insert);
        for (value, want) in [
            ("true", true),
            ("false", false),
            ("1", false),
            ("TRUE", false),
            ("\"true\"", false),
            ("yes", false),
        ] {
            std::fs::write(&path, format!("auto_review_on_insert = {value}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().auto_review_on_insert, want);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kimi_cli_path_parse_and_default() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-kimi-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        let default = Config::load(&path).unwrap();
        assert_eq!(default.kimi_cli_path, "kimi");
        assert!(
            default
                .kimi_workspace_root_path()
                .ends_with("kimi-workspaces")
        );
        std::fs::write(&path, "kimi_cli_path = \"/opt/kimi/bin/kimi\"\n").unwrap();
        assert_eq!(
            Config::load(&path).unwrap().kimi_cli_path,
            "/opt/kimi/bin/kimi"
        );
        std::fs::write(&path, "kimi_cli_path = \"\"\n").unwrap();
        assert_eq!(Config::load(&path).unwrap().kimi_cli_path, "kimi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glass_themes_parse_and_roundtrip() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-glass-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["light", "dark", "glass-light", "glass-dark"] {
            std::fs::write(&path, format!("theme = \"{name}\"\n")).unwrap();
            let cfg = Config::load(&path).unwrap();
            assert_eq!(cfg.theme, name);
            cfg.save(&path).unwrap();
            assert_eq!(Config::load(&path).unwrap().theme, name);
        }
        std::fs::write(&path, "theme = \"glass\"\n").unwrap();
        assert_eq!(Config::load(&path).unwrap().theme, "light");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallpaper_path_and_opacity_are_normalized() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-wallpaper-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        let default = Config::load(&path).unwrap();
        assert_eq!(default.glass_wallpaper_path(), None);
        assert_eq!(default.glass_wallpaper_opacity, 1.0);

        std::fs::write(&path, "glass_wallpaper_path = \"wallpapers/bg.png\"\n").unwrap();
        assert_eq!(
            Config::load(&path).unwrap().glass_wallpaper_path(),
            Some(crate::data_dir().join("wallpapers/bg.png"))
        );
        for (input, want) in [
            ("-0.5", 0.0),
            ("1.5", 1.0),
            ("0.35", 0.35),
            ("NaN", 1.0),
            ("inf", 1.0),
            ("invalid", 1.0),
        ] {
            std::fs::write(&path, format!("glass_wallpaper_opacity = {input}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().glass_wallpaper_opacity, want);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renderer_parse_validates_and_preserves_on_save() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-renderer-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        // 合法值
        for (input, want) in [
            ("renderer = \"software\"", "software"),
            ("renderer = \"femtovg\"", "femtovg"),
        ] {
            std::fs::write(&path, input).unwrap();
            assert_eq!(Config::load(&path).unwrap().renderer, want);
        }
        // 非法值忽略回默认（告警不打断加载）
        std::fs::write(&path, "renderer = \"skia\"").unwrap();
        assert_eq!(Config::load(&path).unwrap().renderer, "");
        // 手写的 renderer 行不受设置页保存影响（save 只改已知键，未知行原样保留）
        std::fs::write(&path, "renderer = \"software\"\n").unwrap();
        let cfg = Config::load(&path).unwrap();
        cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("renderer = \"software\""),
            "renderer 行应被保留"
        );
        assert_eq!(Config::load(&path).unwrap().renderer, "software");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_roundtrip_preserves_comments() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-save-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = Config::load(&path).unwrap(); // 生成模板

        let cfg = Config {
            backend_mode: "remote".into(),
            remote_backend_url: "https://[2001:db8::10]:8443/".into(),
            remote_backend_token: "0123456789abcdef0123456789abcdef".into(),
            remote_backends: vec![RemoteBackend {
                name: "default".into(),
                url: "https://[2001:db8::10]:8443/".into(),
                token: "0123456789abcdef0123456789abcdef".into(),
            }],
            remote_backend_name: "default".into(),
            server_url: "http://nas:6185".into(),
            sync_token: "tok-1".into(),
            astrbot_api_key: "ak-1".into(),
            github_token: Some("ghp_x".into()),
            proxy: "socks5://127.0.0.1:7890".into(),
            repos: vec!["a/b".into(), "c/d".into()],
            poll_interval_min: 15,
            theme: "dark".into(),
            glass_wallpaper_path: r#"D:\壁纸\Glass 背景.jpg"#.into(),
            glass_wallpaper_opacity: 0.42,
            language: "en".into(),
            font_scale: 1.15,
            renderer: String::new(),
            llm_base_url: "http://nas:11434/v1".into(),
            llm_api_key: Some("sk-test".into()),
            llm_model: "qwen3-coder".into(),
            ocr_path: "D:/tools/ocr.exe".into(),
            review_concurrency: 5,
            auto_review_on_insert: true,
            auto_agent_rereview: true,
            agent_review_concurrency: 3,
            kimi_cli_path: "/opt/kimi/bin/kimi".into(),
            kimi_workspace_root: r#"D:\Kimi\工作 区"#.into(),
            web_bind: "100.100.100.100".into(),
            web_port: 9876,
            web_token: "0123456789abcdef0123456789abcdef".into(),
            web_kimi_enabled: true,
            profiles: Vec::new(),
            active_profile: "local".into(),
            window_width: Some(1440.0),
            window_height: Some(810.5),
            panel_width: Some(460.0),
        };
        cfg.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# 轮询/自动同步间隔（分钟）"), "注释应保留");
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.backend_mode, "remote");
        assert_eq!(loaded.remote_backend_url, "https://[2001:db8::10]:8443/");
        assert_eq!(
            loaded.remote_backend_token,
            "0123456789abcdef0123456789abcdef"
        );
        assert_eq!(loaded.server_url, "http://nas:6185");
        assert_eq!(loaded.sync_token, "tok-1");
        assert_eq!(loaded.astrbot_api_key, "ak-1");
        assert_eq!(loaded.github_token.as_deref(), Some("ghp_x"));
        assert_eq!(loaded.proxy, "socks5://127.0.0.1:7890");
        assert_eq!(loaded.repos, vec!["a/b".to_string(), "c/d".to_string()]);
        assert_eq!(loaded.poll_interval_min, 15);
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.glass_wallpaper_path, r#"D:\壁纸\Glass 背景.jpg"#);
        assert_eq!(loaded.glass_wallpaper_opacity, 0.42);
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.font_scale, 1.15);
        assert_eq!(loaded.llm_base_url, "http://nas:11434/v1");
        assert_eq!(loaded.llm_api_key.as_deref(), Some("sk-test"));
        assert_eq!(loaded.llm_model, "qwen3-coder");
        assert_eq!(loaded.ocr_path, "D:/tools/ocr.exe");
        assert_eq!(loaded.review_concurrency, 5);
        assert!(loaded.auto_review_on_insert);
        assert!(loaded.auto_agent_rereview);
        assert_eq!(loaded.agent_review_concurrency, 3);
        assert_eq!(loaded.kimi_cli_path, "/opt/kimi/bin/kimi");
        assert_eq!(loaded.kimi_workspace_root, r#"D:\Kimi\工作 区"#);
        assert_eq!(loaded.web_bind, "100.100.100.100");
        assert_eq!(loaded.web_port, 9876);
        assert_eq!(loaded.web_token, "0123456789abcdef0123456789abcdef");
        assert!(loaded.web_kimi_enabled);
        assert_eq!(loaded.window_width, Some(1440.0));
        assert_eq!(loaded.window_height, Some(810.5));
        assert_eq!(loaded.panel_width, Some(460.0));
        assert!(!loaded.is_unconfigured());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_geometry_rejects_invalid_and_omits_none_on_save() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-geom-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "window_width = abc\nwindow_height = -5\npanel_width = 0\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.window_width, None);
        assert_eq!(cfg.window_height, None);
        assert_eq!(cfg.panel_width, None);

        std::fs::write(&path, "theme = \"dark\"\n").unwrap();
        Config::default().save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for key in ["window_width", "window_height", "panel_width"] {
            assert!(!text.contains(key), "None 不写键");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_roundtrip_escapes_and_inline_comments() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-esc-{}", std::process::id()));
        let path = dir.join("config.toml");
        // 行内注释（引号外）不应读入值；引号内的 # 不是注释
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "sync_token = \"abc\" # 备注\n\
             server_url = \"http://x/#frag\" # 另一个备注\n\
             poll_interval_min = 7 # 分钟\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.sync_token, "abc");
        assert_eq!(cfg.server_url, "http://x/#frag");
        assert_eq!(cfg.poll_interval_min, 7);

        // 含 \ 和 " 的值：保存后再读回必须一致（quote 转义 / unquote 反转义对称）
        let mut cfg = Config::default();
        cfg.sync_token = "a\\b\"c".into();
        cfg.ocr_path = "D:\\tools\\ocr.exe".into();
        cfg.llm_model = "say \"hi\"\\ok".into();
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.sync_token, "a\\b\"c");
        assert_eq!(loaded.ocr_path, "D:\\tools\\ocr.exe");
        assert_eq!(loaded.llm_model, "say \"hi\"\\ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unquote_preserves_unquoted_values() {
        assert_eq!(unquote("plain"), "plain");
    }

    #[test]
    fn llm_key_prefers_env_and_falls_back_to_config() {
        for (env, config, want) in [
            (None, None, None),
            (None, Some("sk-cfg"), Some("sk-cfg")),
            (Some(""), Some("sk-cfg"), Some("sk-cfg")),
            (Some("sk-env"), Some("sk-cfg"), Some("sk-env")),
            (Some("sk-env"), None, Some("sk-env")),
            (Some(""), None, None),
            (None, Some(""), None),
        ] {
            assert_eq!(
                resolve_llm_key(env.map(str::to_owned), config.map(str::to_owned)),
                want.map(str::to_owned)
            );
        }
    }

    #[test]
    fn llm_base_url_normalizes_on_load_and_save() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-llm-base-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        for (value, want) in [
            ("\"\"", DEFAULT_LLM_BASE_URL),
            ("\"   \"", DEFAULT_LLM_BASE_URL),
            ("\"/\"", DEFAULT_LLM_BASE_URL),
            (
                "\" https://llm.example.test/v1/ \"",
                "https://llm.example.test/v1",
            ),
        ] {
            std::fs::write(&path, format!("llm_base_url = {value}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().llm_base_url, want);
        }

        let mut cfg = Config::default();
        cfg.llm_base_url = "   ".into();
        cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!("llm_base_url = \"{DEFAULT_LLM_BASE_URL}\"")));
        assert_eq!(
            Config::load(&path).unwrap().llm_base_url,
            DEFAULT_LLM_BASE_URL
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_interval_is_normalized_on_parse_and_save() {
        assert_eq!(normalize_poll_interval_min(i128::MIN), POLL_INTERVAL_MIN);
        assert_eq!(normalize_poll_interval_min(i128::MAX), POLL_INTERVAL_MAX);
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-poll-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        for (value, want) in [
            ("-1", POLL_INTERVAL_MIN),
            ("0", POLL_INTERVAL_MIN),
            ("1", POLL_INTERVAL_MIN),
            ("120", POLL_INTERVAL_MAX),
            ("121", POLL_INTERVAL_MAX),
            ("18446744073709551615", POLL_INTERVAL_MAX),
            ("invalid", DEFAULT_POLL_INTERVAL_MIN),
        ] {
            std::fs::write(&path, format!("poll_interval_min = {value}\n")).unwrap();
            assert_eq!(Config::load(&path).unwrap().poll_interval_min, want);
        }

        let mut cfg = Config::default();
        cfg.poll_interval_min = u64::MAX;
        cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("poll_interval_min = 120"));
        assert_eq!(
            Config::load(&path).unwrap().poll_interval_min,
            POLL_INTERVAL_MAX
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unconfigured_detection() {
        assert!(Config::default().is_unconfigured());
        let mut c = Config::default();
        c.repos = vec!["owner/repo".into()];
        assert!(c.is_unconfigured()); // 模板占位
        c.repos = vec!["vllm-project/vllm".into()];
        assert!(!c.is_unconfigured());
    }

    // ── 多数据源档案（P1）──

    fn profile(name: &str, url: &str, token: &str, key: &str) -> Profile {
        Profile {
            name: name.into(),
            server_url: url.into(),
            sync_token: token.into(),
            api_key: key.into(),
        }
    }

    #[test]
    fn profile_roundtrip_and_stale_lines_removed() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-prof-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = Config::load(&path).unwrap(); // 生成模板

        let mut cfg = Config::default();
        cfg.profiles = vec![
            profile("nas", "http://nas:6185", "tok-nas", "ak-nas"),
            profile("home_srv", "http://home:6185", "tok-home", ""),
        ];
        cfg.active_profile = "nas".into();
        cfg.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("profile.nas.server_url = \"http://nas:6185\""));
        assert!(text.contains("profile.home_srv.api_key = \"\""));
        assert!(text.contains("active_profile = \"nas\""));
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.profiles, cfg.profiles);
        assert_eq!(loaded.active_profile, "nas");
        assert_eq!(
            loaded.active_sync(),
            Some(profile("nas", "http://nas:6185", "tok-nas", "ak-nas"))
        );
        assert_eq!(
            loaded.profile_names(),
            vec![
                "local".to_string(),
                "nas".to_string(),
                "home_srv".to_string()
            ]
        );

        // 删掉一个档案后保存：旧的 profile.home_srv.* 行应被清除（先摘后重写）
        loaded
            .profiles
            .iter()
            .find(|p| p.name == "home_srv")
            .unwrap();
        let mut cfg2 = loaded;
        cfg2.profiles.retain(|p| p.name != "home_srv");
        cfg2.save(&path).unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert!(!text2.contains("profile.home_srv."), "已删档案的行应被清除");
        assert!(text2.contains("profile.nas.sync_token"));
        let reloaded = Config::load(&path).unwrap();
        assert_eq!(reloaded.profiles.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_config_migrates_to_default_profile() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-mig-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        // 旧版配置：只有顶层服务器三键，没有 active_profile / profile.* 行
        std::fs::write(
            &path,
            "server_url = \"http://nas:6185\"\nsync_token = \"tok-1\"\nastrbot_api_key = \"ak-1\"\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        // 迁移：default 档从顶层键派生，不进入自定义档案列表
        assert!(cfg.profiles.is_empty());
        assert_eq!(
            cfg.default_profile(),
            profile("default", "http://nas:6185", "tok-1", "ak-1")
        );
        assert_eq!(cfg.active_profile, "default");
        assert_eq!(cfg.active_sync(), Some(cfg.default_profile()));
        assert_eq!(
            cfg.profile_names(),
            vec!["local".to_string(), "default".to_string()]
        );
        // 保存：default 档不落 profile.* 新键；重载后迁移仍成立
        cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("profile.default."),
            "default 档不应落 profile.* 行"
        );
        assert!(text.contains("active_profile = \"default\""));
        let reloaded = Config::load(&path).unwrap();
        assert!(reloaded.profiles.is_empty());
        assert_eq!(reloaded.active_profile, "default");
        assert!(reloaded.has_profile("default"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_profile_defaults_to_local_without_token() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-nod-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "server_url = \"http://x:6185\"\nsync_token = \"\"\n").unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.active_profile, "local");
        assert!(!cfg.has_profile("default"));
        assert_eq!(cfg.profile_names(), vec!["local".to_string()]);
        assert_eq!(cfg.active_sync(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_profile_names_rejected_on_parse() {
        let dir = std::env::temp_dir().join(format!("prdesk-cfg-bad-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "profile.bad name.sync_token = \"x\"\n\
             profile..sync_token = \"x\"\n\
             profile.UPPER.sync_token = \"x\"\n\
             profile.default.sync_token = \"x\"\n\
             profile.nas.sync_token = \"tok\"\n\
             profile.nas.server_url = \"http://nas:6185\"\n\
             profile.nas.bogus = \"?\"\n",
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        // 含空格 / 空名 / 大写 / 保留名 全部拒绝；只有 nas 建档
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.profiles[0].name, "nas");
        assert_eq!(cfg.profiles[0].sync_token, "tok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_sync_semantics() {
        let mut c = Config::default();
        c.active_profile = "local".into();
        assert_eq!(c.active_sync(), None);
        // default：顶层 token 空 → None；非空 → Some（用顶层键构造）
        c.active_profile = "default".into();
        assert_eq!(c.active_sync(), None);
        c.sync_token = "tok".into();
        assert_eq!(c.active_sync().unwrap().sync_token, "tok");
        // 自定义：token 空 → None；非空 → Some；未知名 → None
        c.profiles = vec![
            profile("nas", "http://nas:6185", "", ""),
            profile("home", "http://h:1", "t2", ""),
        ];
        c.active_profile = "nas".into();
        assert_eq!(c.active_sync(), None);
        c.active_profile = "home".into();
        assert_eq!(c.active_sync().unwrap().name, "home");
        c.active_profile = "ghost".into();
        assert_eq!(c.active_sync(), None);
    }

    #[test]
    fn profile_name_validation() {
        assert!(valid_profile_name("nas"));
        assert!(valid_profile_name("home-srv_2"));
        assert!(!valid_profile_name(""));
        assert!(!valid_profile_name("Bad"));
        assert!(!valid_profile_name("a b"));
        assert!(!valid_profile_name("../etc"));
        assert!(!valid_profile_name(&"x".repeat(65)));
        assert!(is_reserved_profile_name("local"));
        assert!(is_reserved_profile_name("default"));
        assert!(!is_reserved_profile_name("nas"));
    }

    fn remote_backend(name: &str, url: &str, token: &str) -> RemoteBackend {
        RemoteBackend {
            name: name.into(),
            url: url.into(),
            token: token.into(),
        }
    }

    #[test]
    fn remote_backends_roundtrip_and_empty_config_has_no_entry() {
        let dir = std::env::temp_dir().join(format!(
            "prdesk-cfg-remote-roundtrip-{}",
            std::process::id()
        ));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(Config::load(&path).unwrap().remote_backends.is_empty());

        let mut cfg = Config::default();
        cfg.upsert_remote_backend("alpha", "https://alpha.example.test", "token-alpha")
            .unwrap();
        cfg.upsert_remote_backend("beta", "https://beta.example.test", "token-beta")
            .unwrap();
        cfg.save(&path).unwrap();

        let loaded = Config::load(&path).unwrap();
        assert_eq!(
            loaded.remote_backends,
            vec![
                remote_backend("alpha", "https://alpha.example.test", "token-alpha"),
                remote_backend("beta", "https://beta.example.test", "token-beta"),
            ]
        );
        assert_eq!(loaded.remote_backend_name, "beta");
        assert_eq!(loaded.remote_backend_url, "https://beta.example.test");
        assert_eq!(loaded.remote_backend_token, "token-beta");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_remote_backend_migrates_to_default() {
        let dir = std::env::temp_dir().join(format!(
            "prdesk-cfg-remote-migration-{}",
            std::process::id()
        ));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "remote_backend_url = \"https://legacy.example.test\"\n\
             remote_backend_token = \"legacy-token\"\n",
        )
        .unwrap();

        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.remote_backend_name, "default");
        assert_eq!(
            cfg.remote_backends,
            vec![remote_backend(
                "default",
                "https://legacy.example.test",
                "legacy-token"
            )]
        );
        cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("remote_backend_name = \"default\""));
        assert!(text.contains("remote_backend.default.url = \"https://legacy.example.test\""));
        assert!(text.contains("remote_backend.default.token = \"legacy-token\""));
        assert_eq!(
            Config::load(&path).unwrap().remote_backends,
            cfg.remote_backends
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_backend_selection_survives_a_b_a_switches() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-remote-switch-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        let mut cfg = Config::default();
        cfg.upsert_remote_backend("alpha", "https://alpha.example.test", "token-alpha")
            .unwrap();
        cfg.upsert_remote_backend("beta", "https://beta.example.test", "token-beta")
            .unwrap();
        cfg.select_remote_backend("alpha").unwrap();
        cfg.save(&path).unwrap();

        let mut loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.remote_backend_name, "alpha");
        loaded.select_remote_backend("beta").unwrap();
        loaded.save(&path).unwrap();
        let mut loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.remote_backend_url, "https://beta.example.test");
        loaded.select_remote_backend("alpha").unwrap();
        loaded.save(&path).unwrap();
        let mut loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.remote_backend_name, "alpha");
        assert_eq!(loaded.remote_backend_url, "https://alpha.example.test");
        assert_eq!(loaded.remote_backend_token, "token-alpha");
        assert!(loaded.select_remote_backend("missing").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_remote_backend_updates_existing_entry_and_current_fields() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-remote-update-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "").unwrap();
        let mut cfg = Config::default();
        cfg.upsert_remote_backend("alpha", "https://old.example.test", "old-token")
            .unwrap();
        cfg.upsert_remote_backend("alpha", "https://new.example.test", "new-token")
            .unwrap();
        assert_eq!(cfg.remote_backends.len(), 1);
        assert_eq!(cfg.remote_backend_url, "https://new.example.test");
        assert_eq!(cfg.remote_backend_token, "new-token");
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(
            loaded.remote_backends,
            vec![remote_backend(
                "alpha",
                "https://new.example.test",
                "new-token"
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_remote_backend_selects_next_or_clears_current_fields() {
        let mut cfg = Config::default();
        cfg.upsert_remote_backend("alpha", "https://alpha.example.test", "token-alpha")
            .unwrap();
        cfg.upsert_remote_backend("beta", "https://beta.example.test", "token-beta")
            .unwrap();
        cfg.select_remote_backend("alpha").unwrap();
        cfg.remove_remote_backend("alpha").unwrap();
        assert_eq!(cfg.remote_backend_name, "beta");
        assert_eq!(cfg.remote_backend_url, "https://beta.example.test");
        assert_eq!(cfg.remote_backend_token, "token-beta");
        cfg.remove_remote_backend("beta").unwrap();
        assert!(cfg.remote_backends.is_empty());
        assert!(cfg.remote_backend_name.is_empty());
        assert!(cfg.remote_backend_url.is_empty());
        assert!(cfg.remote_backend_token.is_empty());
        assert!(cfg.remove_remote_backend("missing").is_err());
    }

    #[test]
    fn upsert_remote_backend_rejects_invalid_names_and_allows_default() {
        let mut cfg = Config::default();
        for name in ["", "Bad", "bad name", "../etc", "bad.name"] {
            assert!(cfg.upsert_remote_backend(name, "url", "token").is_err());
        }
        assert!(
            cfg.upsert_remote_backend(&"x".repeat(65), "url", "token")
                .is_err()
        );
        assert!(cfg.remote_backends.is_empty());
        assert!(cfg.remote_backend_name.is_empty());
        cfg.upsert_remote_backend("default", "https://default.example.test", "token")
            .unwrap();
        assert_eq!(cfg.remote_backend_name, "default");
    }

    #[test]
    fn remote_backend_save_preserves_comments_unknown_lines_and_profiles() {
        let dir =
            std::env::temp_dir().join(format!("prdesk-cfg-remote-comments-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "# keep remote comment\n\
             remote_backend.old.url = \"https://old.example.test\"\n\
             remote_backend.old.token = \"old-token\"\n\
             future_setting = \"keep\"\n\
             # keep profile comment\n\
             profile.nas.server_url = \"https://astrbot.example.test\"\n\
             profile.nas.sync_token = \"sync-token\"\n\
             profile.nas.api_key = \"api-key\"\n",
        )
        .unwrap();
        let mut cfg = Config::load(&path).unwrap();
        cfg.upsert_remote_backend("alpha", "https://alpha.example.test", "token-alpha")
            .unwrap();
        cfg.remove_remote_backend("old").unwrap();
        cfg.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep remote comment"));
        assert!(text.contains("# keep profile comment"));
        assert!(text.contains("future_setting = \"keep\""));
        assert!(text.contains("profile.nas.server_url = \"https://astrbot.example.test\""));
        assert!(text.contains("profile.nas.sync_token = \"sync-token\""));
        assert!(!text.contains("remote_backend.old."));
        assert!(text.contains("remote_backend.alpha.url = \"https://alpha.example.test\""));
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.profiles[0].name, "nas");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
