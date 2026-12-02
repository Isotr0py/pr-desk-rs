mod avatar_api;
mod diff;
mod inbox;
mod mutations;
mod review;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use std::convert::Infallible;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, State, WebSocketUpgrade,
};
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use egui_xterm_pty::{PtyBackend, PtyConfig, TerminalInput, TerminalSize};
use pr_desk_rs::config::{Config, normalize_poll_interval_min};
use pr_desk_rs::db::Db;
use pr_desk_rs::diffview;
use pr_desk_rs::workbench::{
    MutationScope, MutationScopeMismatch, PrDetailResponse, PrList, PrListResponse, ReviewMarkdown,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc::UnboundedSender, watch};
use tower_http::services::{ServeDir, ServeFile};

use crate::kimi_terminal::{self, KimiKey};
use crate::state::{App, Cmd, LockRecover, Msg, list_sources};
use crate::worker;

const COOKIE_NAME: &str = "pr_desk_session";
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_BATCH_KEYS: usize = 100;
const MAX_DIFF_LIMIT: usize = 1000;
const EVENT_CHANNEL_CAPACITY: usize = 256;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_FAILURES: usize = 5;
const MAX_KIMI_SESSIONS: usize = 4;
const MAX_KIMI_INPUT: usize = 16 * 1024;
const KIMI_REPLAY_BYTES: usize = 1024 * 1024;
const PROFILE_HEADER: &str = "x-pr-desk-profile";
const GENERATION_HEADER: &str = "x-pr-desk-generation";

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "authentication required",
        )
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    fn too_many(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", message)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        )
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "worker_unavailable",
            message,
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"error": self.message, "code": self.code})),
        )
            .into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

fn scope_mismatch_error(mismatch: &MutationScopeMismatch) -> ApiError {
    let code = if mismatch.expected.profile != mismatch.actual.profile {
        "profile_mismatch"
    } else {
        "generation_mismatch"
    };
    ApiError::new(StatusCode::CONFLICT, code, mismatch.to_string())
}

pub(in crate::web) fn mutation_scope_from_headers(
    state: &WebState,
    headers: &HeaderMap,
) -> ApiResult<MutationScope> {
    for name in [PROFILE_HEADER, GENERATION_HEADER] {
        let mut values = headers.get_all(name).iter();
        if values.next().is_some() && values.next().is_some() {
            return Err(ApiError::bad_request(format!(
                "{name} must be supplied at most once"
            )));
        }
    }
    let current = {
        let app = state.app.lock_recover();
        MutationScope::new(app.cfg.active_profile.clone(), app.profile_generation)
    };
    let profile = headers
        .get(PROFILE_HEADER)
        .map(|value| {
            value
                .to_str()
                .ok()
                .map(str::trim)
                .filter(|profile| !profile.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("x-pr-desk-profile must be a non-empty profile name")
                })
                .map(str::to_string)
        })
        .transpose()?
        .unwrap_or_else(|| current.profile.clone());
    let generation = headers
        .get(GENERATION_HEADER)
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|generation| *generation > 0)
                .ok_or_else(|| {
                    ApiError::bad_request("x-pr-desk-generation must be a positive integer")
                })
        })
        .transpose()?
        .unwrap_or(current.generation);
    let expected = MutationScope::new(profile, generation);
    expected
        .ensure_current(&current)
        .map_err(|mismatch| scope_mismatch_error(&mismatch))?;
    Ok(expected)
}

#[derive(Clone)]
struct EventHub {
    tx: broadcast::Sender<WebEvent>,
    sequence: Arc<AtomicU64>,
    emit_lock: Arc<Mutex<()>>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
struct WebEvent {
    seq: u64,
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
}

impl WebEvent {
    fn new(seq: u64, kind: impl Into<String>) -> Self {
        Self {
            seq,
            kind: kind.into(),
            repo: None,
            number: None,
            head_sha: None,
            text: None,
            status: None,
            code: None,
            profile: None,
            generation: None,
            thread_id: None,
            request_id: None,
            run_id: None,
            phase: None,
            agent_id: None,
            client_id: None,
        }
    }
}

#[derive(Default)]
pub(super) struct EventMetadata {
    pub code: Option<String>,
    pub profile: Option<String>,
    pub generation: Option<u64>,
    pub thread_id: Option<String>,
    pub request_id: Option<u64>,
    pub run_id: Option<String>,
    pub phase: Option<String>,
    pub agent_id: Option<String>,
    pub client_id: Option<String>,
}

impl EventHub {
    fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self {
            tx,
            sequence: Arc::new(AtomicU64::new(0)),
            emit_lock: Arc::new(Mutex::new(())),
        }
    }

    fn emit(
        &self,
        kind: impl Into<String>,
        repo: Option<String>,
        number: Option<i64>,
        head_sha: Option<String>,
        text: Option<String>,
        status: Option<String>,
    ) {
        self.emit_scoped(
            kind,
            repo,
            number,
            head_sha,
            text,
            status,
            EventMetadata::default(),
        );
    }

    fn emit_scoped(
        &self,
        kind: impl Into<String>,
        repo: Option<String>,
        number: Option<i64>,
        head_sha: Option<String>,
        text: Option<String>,
        status: Option<String>,
        metadata: EventMetadata,
    ) {
        let _guard = self.emit_lock.lock_recover();
        let mut event = WebEvent::new(self.sequence.fetch_add(1, Ordering::SeqCst) + 1, kind);
        event.repo = repo;
        event.number = number;
        event.head_sha = head_sha;
        event.text = text;
        event.status = status;
        event.code = metadata.code;
        event.profile = metadata.profile;
        event.generation = metadata.generation;
        event.thread_id = metadata.thread_id;
        event.request_id = metadata.request_id;
        event.run_id = metadata.run_id;
        event.phase = metadata.phase;
        event.agent_id = metadata.agent_id;
        event.client_id = metadata.client_id;
        let _ = self.tx.send(event);
    }

    fn simple(&self, kind: &str) {
        self.emit(kind, None, None, None, None, None);
    }

    fn pr(&self, kind: &str, repo: String, number: i64, head_sha: Option<String>) {
        self.emit(kind, Some(repo), Some(number), head_sha, None, None);
    }

    fn current_sequence(&self) -> u64 {
        self.sequence.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
struct ReviewView {
    status: String,
    progress: String,
    run_id: Option<String>,
    head_sha: Option<String>,
}

#[derive(Default)]
struct LoginThrottle {
    failures: HashMap<IpAddr, VecDeque<Instant>>,
}

impl LoginThrottle {
    fn retry_after(&mut self, ip: IpAddr, now: Instant) -> Option<u64> {
        self.prune(ip, now);
        let count = self.failures.get(&ip).map_or(0, VecDeque::len);
        (count >= LOGIN_MAX_FAILURES).then(|| {
            self.failures
                .get(&ip)
                .and_then(|items| items.front())
                .map(|first| {
                    LOGIN_WINDOW
                        .saturating_sub(now.duration_since(*first))
                        .as_secs()
                })
                .unwrap_or(1)
                .max(1)
        })
    }

    fn failed(&mut self, ip: IpAddr, now: Instant) {
        self.prune(ip, now);
        self.failures.entry(ip).or_default().push_back(now);
    }

    fn succeeded(&mut self, ip: IpAddr) {
        self.failures.remove(&ip);
    }

    fn prune(&mut self, ip: IpAddr, now: Instant) {
        if let Some(items) = self.failures.get_mut(&ip) {
            while items
                .front()
                .is_some_and(|at| now.duration_since(*at) >= LOGIN_WINDOW)
            {
                items.pop_front();
            }
            if items.is_empty() {
                self.failures.remove(&ip);
            }
        }
    }
}

#[derive(Clone)]
struct WebState {
    app: Arc<Mutex<App>>,
    cmd_tx: UnboundedSender<Cmd>,
    token: Arc<str>,
    cookie_value: Arc<str>,
    events: EventHub,
    login: Arc<Mutex<LoginThrottle>>,
    reviews: Arc<Mutex<HashMap<(String, String, i64), ReviewView>>>,
    previews: inbox::PreviewStore,
    kimi: Arc<KimiRegistry>,
    kimi_enabled: bool,
    shutdown_tx: watch::Sender<bool>,
}

impl WebState {
    fn new(
        app: Arc<Mutex<App>>,
        cmd_tx: UnboundedSender<Cmd>,
        token: String,
        kimi_enabled: bool,
    ) -> Self {
        let cookie_value = hex::encode(Sha256::digest(
            format!("pr-desk-web-session-v1\0{token}").as_bytes(),
        ));
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            app,
            cmd_tx,
            token: Arc::from(token),
            cookie_value: Arc::from(cookie_value),
            events: EventHub::new(EVENT_CHANNEL_CAPACITY),
            login: Arc::new(Mutex::new(LoginThrottle::default())),
            reviews: Arc::new(Mutex::new(HashMap::new())),
            previews: inbox::PreviewStore::default(),
            kimi: Arc::new(KimiRegistry::default()),
            kimi_enabled,
            shutdown_tx,
        }
    }

    fn scoped_pr_key(&self, repo: &str, number: i64) -> (String, String, i64) {
        (
            self.app.lock_recover().cfg.active_profile.clone(),
            repo.to_string(),
            number,
        )
    }
}

fn process_worker_message(state: &WebState, msg: Msg) {
    let review_run_finished = matches!(&msg, Msg::ReviewRunFinished(_));
    match msg {
        Msg::Rows(_) => state.events.simple("rows_changed"),
        Msg::Panel(panel) => state.events.pr(
            "pr_changed",
            panel.repo.clone(),
            panel.number,
            Some(panel.head_sha.clone()),
        ),
        Msg::PanelLive {
            repo,
            number,
            head_sha,
            ..
        } => state.events.pr("pr_changed", repo, number, head_sha),
        Msg::DiffParsed {
            repo,
            number,
            head_sha,
            ..
        } => state.events.pr("pr_changed", repo, number, Some(head_sha)),
        Msg::DiffParsedScoped {
            profile,
            generation,
            request_id,
            repo,
            number,
            head_sha,
            ..
        } => diff::process_parsed(
            state, profile, generation, request_id, repo, number, head_sha,
        ),
        Msg::DiffFailedScoped {
            profile,
            generation,
            request_id,
            repo,
            number,
            head_sha,
            code,
            error,
        } => diff::process_failed(
            state, profile, generation, request_id, repo, number, head_sha, code, error,
        ),
        Msg::PanelFailed {
            profile,
            generation,
            repo,
            number,
            code,
            error,
        } => state.events.emit_scoped(
            "panel_failed",
            Some(repo),
            Some(number),
            None,
            Some(error),
            Some("failed".into()),
            EventMetadata {
                code: Some(code.into()),
                profile: Some(profile),
                generation: Some(generation),
                ..EventMetadata::default()
            },
        ),
        Msg::DiffFailed {
            profile,
            generation,
            repo,
            number,
            head_sha,
            code,
            error,
        } => state.events.emit_scoped(
            "diff_failed",
            Some(repo),
            Some(number),
            Some(head_sha),
            Some(error),
            Some("failed".into()),
            EventMetadata {
                code: Some(code.into()),
                profile: Some(profile),
                generation: Some(generation),
                ..EventMetadata::default()
            },
        ),
        Msg::InboxRows(rows) => {
            {
                let mut app = state.app.lock_recover();
                app.inbox = rows;
                app.inbox_view = crate::state::inbox_filtered(&app);
                app.inbox_loading_more = false;
            }
            state.events.simple("inbox_changed");
        }
        msg @ Msg::NotifDetailScoped { .. } => {
            inbox::process_scoped_message(state, msg);
        }
        Msg::ReviewRunProgress(event) | Msg::ReviewRunFinished(event) => {
            review::process_run_event(state, event, review_run_finished);
        }
        Msg::ReviewInteractionSettled(settlement) => {
            review::process_interaction_settlement(state, settlement);
        }
        Msg::ReviewProgress { repo, number, text } => {
            let key = state.scoped_pr_key(&repo, number);
            let head_sha = current_head(&state.app, &repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "running".into(),
                    progress: text.clone(),
                    run_id: None,
                    head_sha: head_sha.clone(),
                },
            );
            state.events.emit(
                "review_progress",
                Some(repo.clone()),
                Some(number),
                head_sha,
                Some(text),
                Some("running".into()),
            );
        }
        Msg::ReviewDone { repo, number } => {
            let key = state.scoped_pr_key(&repo, number);
            let head_sha = current_head(&state.app, &repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "done".into(),
                    progress: String::new(),
                    run_id: None,
                    head_sha: head_sha.clone(),
                },
            );
            worker::reload_rows_global(&state.app);
            state.events.emit(
                "review_done",
                Some(repo),
                Some(number),
                head_sha,
                None,
                Some("done".into()),
            );
        }
        Msg::ReviewFailed { repo, number, err } => {
            let key = state.scoped_pr_key(&repo, number);
            let head_sha = current_head(&state.app, &repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "failed".into(),
                    progress: err.clone(),
                    run_id: None,
                    head_sha: head_sha.clone(),
                },
            );
            state.events.emit(
                "review_failed",
                Some(repo.clone()),
                Some(number),
                head_sha,
                Some(err),
                Some("failed".into()),
            );
        }
        Msg::ReviewSettled(settlement) => review::process_settlement(state, settlement),
        Msg::Status(text) => state.events.emit(
            "operation_status",
            None,
            None,
            None,
            Some(text),
            Some("message".into()),
        ),
        Msg::RefreshDone(_) => {
            state.events.emit(
                "operation_status",
                None,
                None,
                None,
                None,
                Some("refresh_done".into()),
            );
            state.events.simple("bootstrap_changed");
        }
        Msg::SyncFinished => {
            state.events.emit(
                "operation_status",
                None,
                None,
                None,
                None,
                Some("sync_done".into()),
            );
            state.events.simple("bootstrap_changed");
        }
        Msg::Profiles { active, .. } => {
            state
                .reviews
                .lock_recover()
                .retain(|(profile, _, _), _| profile == &active);
            inbox::retain_profile(state, &active);
            state.events.simple("bootstrap_changed");
            state.events.simple("resync");
        }
        Msg::ClosePanel => state.events.simple("profile_changed"),
        Msg::InboxLoading(_) | Msg::StatusBarRefresh => {
            state.events.simple("bootstrap_changed");
        }
        _ => {}
    }
}

fn current_head(app: &Arc<Mutex<App>>, repo: &str, number: i64) -> Option<String> {
    app.lock_recover()
        .db
        .pr_head_sha(repo, number)
        .ok()
        .flatten()
        .filter(|head| !head.is_empty())
}

pub(crate) fn validate_token(token: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        token.len() >= 32,
        "web token must contain at least 32 bytes"
    );
    anyhow::ensure!(token.len() <= 4096, "web token is unreasonably large");
    Ok(())
}

pub(crate) fn generate_token() -> anyhow::Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(hex::encode(bytes))
}

fn load_token() -> anyhow::Result<String> {
    let direct = std::env::var("PR_DESK_WEB_TOKEN").ok();
    let file = std::env::var_os("PR_DESK_WEB_TOKEN_FILE");
    anyhow::ensure!(
        direct.is_some() != file.is_some(),
        "set exactly one of PR_DESK_WEB_TOKEN or PR_DESK_WEB_TOKEN_FILE"
    );
    let token = match (direct, file) {
        (Some(token), None) => token,
        (None, Some(path)) => std::fs::read_to_string(PathBuf::from(path))?
            .trim_end_matches(['\r', '\n'])
            .to_string(),
        _ => unreachable!(),
    };
    validate_token(&token)?;
    Ok(token)
}

pub(crate) fn valid_bind(ip: IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    match ip {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            octets[0] == 100 && (64..=127).contains(&octets[1])
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return valid_bind(IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
        }
    }
}

fn webui_dist() -> anyhow::Result<PathBuf> {
    let candidates = std::env::var_os("PR_DESK_WEBUI_DIST")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            pr_desk_rs::exe_dir().join("webui"),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("webui/dist"),
        ]);
    for candidate in candidates {
        if candidate.is_dir() && candidate.join("index.html").is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!(
        "React assets not found; build webui/dist or set PR_DESK_WEBUI_DIST to a directory containing index.html"
    )
}

fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE_NAME).then_some(value))
}

fn constant_time_eq(expected: &str, actual: &str) -> bool {
    expected.as_bytes().ct_eq(actual.as_bytes()).into()
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

fn same_origin(headers: &HeaderMap) -> bool {
    let (Some(origin), Some(host)) = (
        headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
        headers.get(HOST).and_then(|value| value.to_str().ok()),
    ) else {
        return false;
    };
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    if !authority
        .host()
        .eq_ignore_ascii_case(url.host_str().unwrap_or(""))
    {
        return false;
    }
    let origin_port = url.port_or_known_default();
    match authority.port_u16() {
        Some(port) => Some(port) == origin_port,
        None => url
            .port()
            .is_none_or(|port| Some(port) == url.port_or_known_default()),
    }
}

async fn security_headers(request: axum::extract::Request, next: Next) -> Response {
    let is_api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        ),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    if is_api {
        headers.insert("cache-control", HeaderValue::from_static("no-store"));
    }
    response
}

async fn authenticate(
    State(state): State<WebState>,
    method: Method,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> ApiResult<Response> {
    let authenticated =
        cookie_value(&headers).is_some_and(|cookie| constant_time_eq(&state.cookie_value, cookie));
    if !authenticated {
        return Err(ApiError::unauthorized());
    }
    if !matches!(method, Method::GET | Method::HEAD) {
        if !same_origin(&headers) {
            return Err(ApiError::forbidden("cross-origin mutation rejected"));
        }
        mutation_scope_from_headers(&state, &headers)?;
    }
    Ok(next.run(request).await)
}

fn no_content_with_cookie(value: String) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&value) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

struct RemoteIp(Option<IpAddr>);

impl<S> FromRequestParts<S> for RemoteIp
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ConnectInfo(address)| address.ip()),
        ))
    }
}

async fn login(
    State(state): State<WebState>,
    RemoteIp(remote): RemoteIp,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if !same_origin(&headers) {
        return Err(ApiError::forbidden("cross-origin login rejected"));
    }
    let ip = remote.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    if state
        .login
        .lock_recover()
        .retry_after(ip, Instant::now())
        .is_some()
    {
        return Err(ApiError::too_many("too many failed login attempts"));
    }
    let valid = bearer_token(&headers).is_some_and(|token| constant_time_eq(&state.token, token));
    if !valid {
        state.login.lock_recover().failed(ip, Instant::now());
        return Err(ApiError::unauthorized());
    }
    state.login.lock_recover().succeeded(ip);
    Ok(no_content_with_cookie(format!(
        "{COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800",
        state.cookie_value
    )))
}

async fn logout() -> Response {
    no_content_with_cookie(format!(
        "{COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
    ))
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("API route not found")
}

async fn bootstrap(State(state): State<WebState>) -> Json<Value> {
    let app = state.app.lock_recover();
    Json(json!({
        "language": app.cfg.language,
        "active_profile": app.cfg.active_profile,
        "profile_generation": app.profile_generation,
        "profiles": app.cfg.profile_names(),
        "total": app.total,
        "rate_limit": *app.rate_limit.lock_recover(),
        "gh_refreshing": app.gh_refreshing,
        "sync_inflight": app.sync_inflight,
        "assigned_sync_inflight": app.assigned_sync_inflight,
        "kimi_enabled": state.kimi_enabled,
        "version": env!("CARGO_PKG_VERSION"),
        "repos_count": app.cfg.repos.len(),
        "sync_enabled": app.cfg.active_sync().is_some(),
    }))
}

fn query_pr_list(state: &WebState) -> ApiResult<(PrList, bool)> {
    let app = state.app.lock_recover();
    let rows = app
        .db
        .list_prs(list_sources(&app.cfg))
        .map_err(ApiError::internal)?;
    let rows = PrList::try_from(rows).map_err(ApiError::internal)?;
    let pending = app.gh_refreshing || app.sync_inflight || app.assigned_sync_inflight;
    Ok((rows, pending))
}

async fn list_prs(State(state): State<WebState>) -> ApiResult<Json<PrList>> {
    let (rows, _) = query_pr_list(&state)?;
    Ok(Json(rows))
}

async fn workbench_prs(State(state): State<WebState>) -> ApiResult<Json<PrListResponse>> {
    let (rows, pending) = query_pr_list(&state)?;
    Ok(Json(PrListResponse::new(rows, pending)))
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(in crate::web) fn repo_name(owner: &str, repo: &str) -> ApiResult<String> {
    if valid_repo_part(owner) && valid_repo_part(repo) {
        Ok(format!("{owner}/{repo}"))
    } else {
        Err(ApiError::bad_request("invalid repository"))
    }
}

fn ensure_pr_exists(app: &Arc<Mutex<App>>, repo: &str, number: i64) -> ApiResult<()> {
    if number <= 0 {
        return Err(ApiError::bad_request("invalid pull request number"));
    }
    let exists = app
        .lock_recover()
        .db
        .pr_exists(repo, number)
        .map_err(ApiError::internal)?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found("pull request not found"))
    }
}

fn detail_view(state: &WebState, snapshot: worker::DetailSnapshot) -> PrDetailResponse {
    let worker::DetailSnapshot {
        mut panel,
        row,
        diff,
    } = snapshot;
    let scoped_pr_key = state.scoped_pr_key(&panel.repo, panel.number);
    let review_view = state.reviews.lock_recover().get(&scoped_pr_key).cloned();
    if let Some(view) = review_view.filter(|view| {
        let head_matches = view
            .head_sha
            .as_deref()
            .is_none_or(|head| head == panel.head_sha);
        let run_matches = match (&view.run_id, &panel.review.run) {
            (Some(event_run), Some(current_run)) => event_run == &current_run.id,
            (None, None) => true,
            _ => false,
        };
        head_matches && run_matches
    }) {
        panel.review_status = view.status;
        panel.review_progress = view.progress;
    }
    PrDetailResponse::new(panel, &row, diff.is_some())
}

async fn pr_detail(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<Json<PrDetailResponse>> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let snapshot = worker::assemble_detail(&state.app, &repo, number)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("pull request not found"))?;
    Ok(Json(detail_view(&state, snapshot)))
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct DiffQuery {
    offset: usize,
    limit: usize,
}

impl Default for DiffQuery {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: 500,
        }
    }
}

fn diff_kind_name(kind: diffview::LineKind) -> &'static str {
    match kind {
        diffview::LineKind::Add => "add",
        diffview::LineKind::Del => "del",
        diffview::LineKind::Hunk => "hunk",
        diffview::LineKind::Meta => "meta",
        diffview::LineKind::Ctx => "ctx",
    }
}

fn diff_page(
    diff: &str,
    head_sha: String,
    file_index: usize,
    offset: usize,
    limit: usize,
) -> Option<Value> {
    let (path, text) = diffview::split_files(diff).into_iter().nth(file_index)?;
    let parsed_lines = diffview::numbered_lines(&text);
    let total = parsed_lines.len();
    let lines = parsed_lines
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(kind, text, number)| {
            json!({"kind": diff_kind_name(kind), "text": text, "number": number})
        })
        .collect::<Vec<_>>();
    Some(json!({
        "path": path,
        "offset": offset,
        "limit": limit,
        "total": total,
        "head_sha": head_sha,
        "lines": lines,
    }))
}

async fn pr_diff(
    State(state): State<WebState>,
    Path((owner, repo, number, file_index)): Path<(String, String, i64, String)>,
    Query(query): Query<DiffQuery>,
) -> ApiResult<Json<Value>> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    if query.limit == 0 || query.limit > MAX_DIFF_LIMIT {
        return Err(ApiError::bad_request("limit must be between 1 and 1000"));
    }
    let file_index = file_index
        .parse::<usize>()
        .map_err(|_| ApiError::not_found("diff file not found"))?;
    let (head_sha, diff) = {
        let app = state.app.lock_recover();
        let head_sha = app
            .db
            .pr_head_sha(&repo, number)
            .map_err(ApiError::internal)?
            .unwrap_or_default();
        let diff = app.db.get_diff(&repo, number).map_err(ApiError::internal)?;
        (head_sha, diff)
    };
    let Some(diff) = diff else {
        return Err(ApiError::not_found("diff file not found"));
    };
    let page = tokio::task::spawn_blocking(move || {
        diff_page(&diff, head_sha, file_index, query.offset, query.limit)
    })
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(|| ApiError::not_found("diff file not found"))?;
    Ok(Json(page))
}

pub(in crate::web) fn send_command(state: &WebState, command: Cmd) -> ApiResult<()> {
    state
        .cmd_tx
        .send(command)
        .map_err(|_| ApiError::unavailable("background worker is not running"))
}

async fn review_markdown(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<Json<ReviewMarkdown>> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let app = state.app.lock_recover();
    let review = app
        .db
        .get_review(&repo, number)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("review not found"))?;
    let mut markdown = ReviewMarkdown::new(&repo, number, &review, &app.cfg.language);
    if let Some(report) = pr_desk_rs::review::store::latest_report_run(&app.db, &repo, number)
        .map_err(ApiError::internal)?
        .and_then(|run| run.report)
        .filter(|report| report.head_sha == review["head_sha"].as_str().unwrap_or(""))
    {
        markdown.markdown = report.to_markdown();
    }
    Ok(Json(markdown))
}

#[derive(Clone, Copy)]
enum Operation {
    Refresh,
    Sync,
    Assigned,
}

fn begin_operation(
    state: &WebState,
    operation: Operation,
    scope: Option<MutationScope>,
) -> ApiResult<()> {
    let command = {
        let mut app = state.app.lock_recover();
        if let Some(expected) = &scope {
            let current =
                MutationScope::new(app.cfg.active_profile.clone(), app.profile_generation);
            expected
                .ensure_current(&current)
                .map_err(|mismatch| scope_mismatch_error(&mismatch))?;
        }
        let flag = match operation {
            Operation::Refresh => &mut app.gh_refreshing,
            Operation::Sync => &mut app.sync_inflight,
            Operation::Assigned => &mut app.assigned_sync_inflight,
        };
        if *flag {
            return Err(ApiError::conflict("operation is already running"));
        }
        *flag = true;
        match operation {
            Operation::Refresh => Cmd::RefreshGithub,
            Operation::Sync => Cmd::Sync,
            Operation::Assigned => Cmd::SyncAssigned,
        }
    };
    if let Err(error) = match scope {
        Some(scope) => mutations::send_scoped_command(state, scope, command),
        None => send_command(state, command),
    } {
        let mut app = state.app.lock_recover();
        match operation {
            Operation::Refresh => app.gh_refreshing = false,
            Operation::Sync => app.sync_inflight = false,
            Operation::Assigned => app.assigned_sync_inflight = false,
        }
        return Err(error);
    }
    state.events.simple("bootstrap_changed");
    Ok(())
}

async fn refresh_all(State(state): State<WebState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    begin_operation(&state, Operation::Refresh, Some(scope))?;
    Ok(StatusCode::ACCEPTED)
}

async fn sync(State(state): State<WebState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    begin_operation(&state, Operation::Sync, Some(scope))?;
    Ok(StatusCode::ACCEPTED)
}

async fn sync_assigned(State(state): State<WebState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    begin_operation(&state, Operation::Assigned, Some(scope))?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileSwitch {
    name: String,
}

async fn switch_profile(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<ProfileSwitch>,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let valid = {
        let app = state.app.lock_recover();
        app.cfg.has_profile(&body.name)
            && (body.name == "local" || pr_desk_rs::config::valid_profile_name(&body.name))
    };
    if !valid {
        return Err(ApiError::bad_request("unknown or invalid profile"));
    }
    mutations::send_scoped_command(&state, scope, Cmd::SwitchProfile(body.name))?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxRefresh {
    all: Option<bool>,
    more: Option<bool>,
}

fn refresh_inbox_with_scope(
    state: &WebState,
    scope: MutationScope,
    body: InboxRefresh,
) -> ApiResult<StatusCode> {
    if let Some(all) = body.all {
        let mut app = state.app.lock_recover();
        let current = MutationScope::new(app.cfg.active_profile.clone(), app.profile_generation);
        scope
            .ensure_current(&current)
            .map_err(|mismatch| scope_mismatch_error(&mismatch))?;
        if app.inbox_all != all {
            app.inbox_all = all;
            app.inbox_page = 1;
            app.inbox_has_more = false;
        }
    }
    mutations::send_scoped_command(
        &state,
        scope,
        if body.more.unwrap_or(false) {
            Cmd::FetchInboxMore
        } else {
            Cmd::FetchInbox
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

async fn refresh_inbox(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<InboxRefresh>,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    refresh_inbox_with_scope(&state, scope, body)
}

pub(super) fn valid_thread_id(thread_id: &str) -> bool {
    !thread_id.is_empty()
        && thread_id.len() <= 128
        && thread_id.bytes().all(|byte| byte.is_ascii_digit())
}

async fn mark_notification_read(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    if !valid_thread_id(&thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    let scope = mutation_scope_from_headers(&state, &headers)?;
    mutations::send_scoped_command(&state, scope, Cmd::MarkNotifRead(thread_id))?;
    Ok(StatusCode::ACCEPTED)
}

async fn mark_all_notifications_read(
    State(state): State<WebState>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    mutations::send_scoped_command(&state, scope, Cmd::MarkAllNotifsRead)?;
    Ok(StatusCode::ACCEPTED)
}

async fn events_ws(
    State(state): State<WebState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !same_origin(&headers) {
        return Err(ApiError::forbidden("cross-origin WebSocket rejected"));
    }
    Ok(upgrade
        .max_message_size(MAX_BODY_BYTES)
        .max_frame_size(MAX_KIMI_INPUT)
        .on_upgrade(move |socket| async move { stream_events(state, socket).await }))
}

async fn stream_events(state: WebState, mut socket: WebSocket) {
    let mut receiver = state.events.tx.subscribe();
    let mut shutdown = state.shutdown_tx.subscribe();
    let mut skip_through = 0;
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            event = receiver.recv() => {
                let event = match event {
                    Ok(event) if event.seq <= skip_through => continue,
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let seq = state.events.current_sequence();
                        skip_through = seq;
                        WebEvent::new(seq, "resync")
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let Ok(text) = serde_json::to_string(&event) else { continue };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum PtyEvent {
    Output(Vec<u8>),
    Ready,
    Exit(Option<u32>),
    Error(String),
}

#[derive(Debug, Default)]
struct ReplayBuffer {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
}

impl ReplayBuffer {
    fn push(&mut self, mut bytes: Vec<u8>) {
        if bytes.len() >= KIMI_REPLAY_BYTES {
            bytes = bytes.split_off(bytes.len() - KIMI_REPLAY_BYTES);
            self.chunks.clear();
            self.bytes = 0;
        }
        self.bytes += bytes.len();
        self.chunks.push_back(bytes);
        while self.bytes > KIMI_REPLAY_BYTES {
            let overflow = self.bytes - KIMI_REPLAY_BYTES;
            let Some(front) = self.chunks.front_mut() else {
                break;
            };
            if front.len() <= overflow {
                self.bytes -= front.len();
                self.chunks.pop_front();
            } else {
                front.drain(..overflow);
                self.bytes -= overflow;
            }
        }
    }

    fn snapshot(&self) -> Vec<Vec<u8>> {
        self.chunks.iter().cloned().collect()
    }
}

#[derive(Debug)]
struct SessionHub {
    replay: ReplayBuffer,
    tx: broadcast::Sender<PtyEvent>,
    ready: bool,
    exited: Option<Option<u32>>,
    error: Option<String>,
}

impl SessionHub {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            replay: ReplayBuffer::default(),
            tx,
            ready: false,
            exited: None,
            error: None,
        }
    }

    fn output(&mut self, bytes: Vec<u8>) {
        self.replay.push(bytes.clone());
        let _ = self.tx.send(PtyEvent::Output(bytes));
    }

    fn ready(&mut self) {
        self.ready = true;
        let _ = self.tx.send(PtyEvent::Ready);
    }

    fn exit(&mut self, code: Option<u32>) {
        self.exited = Some(code);
        let _ = self.tx.send(PtyEvent::Exit(code));
    }

    fn error(&mut self, error: String) {
        self.error = Some(error.clone());
        let _ = self.tx.send(PtyEvent::Error(error));
    }
}

enum PtyCommand {
    Input(Vec<u8>),
    Resize(TerminalSize),
    Close,
}

struct KimiSession {
    commands: std_mpsc::SyncSender<PtyCommand>,
    hub: Arc<Mutex<SessionHub>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl KimiSession {
    fn start(config: PtyConfig) -> anyhow::Result<Arc<Self>> {
        let (commands, receiver) = std_mpsc::sync_channel(128);
        let hub = Arc::new(Mutex::new(SessionHub::new()));
        let thread_hub = hub.clone();
        let thread = std::thread::Builder::new()
            .name("pr-desk-web-kimi".into())
            .spawn(move || run_pty(config, receiver, thread_hub))?;
        Ok(Arc::new(Self {
            commands,
            hub,
            thread: Mutex::new(Some(thread)),
        }))
    }

    fn attach(&self) -> (broadcast::Receiver<PtyEvent>, Vec<Vec<u8>>, Vec<PtyEvent>) {
        let hub = self.hub.lock_recover();
        let receiver = hub.tx.subscribe();
        let replay = hub.replay.snapshot();
        let mut status = Vec::new();
        if let Some(error) = &hub.error {
            status.push(PtyEvent::Error(error.clone()));
        }
        if hub.ready {
            status.push(PtyEvent::Ready);
        }
        if let Some(code) = hub.exited {
            status.push(PtyEvent::Exit(code));
        }
        (receiver, replay, status)
    }

    fn input(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.commands
            .try_send(PtyCommand::Input(bytes))
            .map_err(|error| error.to_string())
    }

    fn resize(&self, size: TerminalSize) -> Result<(), String> {
        self.commands
            .try_send(PtyCommand::Resize(size))
            .map_err(|error| error.to_string())
    }

    fn is_exited(&self) -> bool {
        self.hub.lock_recover().exited.is_some()
    }

    fn close(&self) {
        let _ = self.commands.send(PtyCommand::Close);
        if let Some(thread) = self.thread.lock_recover().take() {
            let _ = thread.join();
        }
    }
}

impl Drop for KimiSession {
    fn drop(&mut self) {
        let _ = self.commands.try_send(PtyCommand::Close);
    }
}

fn run_pty(
    config: PtyConfig,
    commands: std_mpsc::Receiver<PtyCommand>,
    hub: Arc<Mutex<SessionHub>>,
) {
    let mut backend = match PtyBackend::spawn(config) {
        Ok(backend) => backend,
        Err(error) => {
            hub.lock_recover().error(error.to_string());
            hub.lock_recover().exit(None);
            return;
        }
    };
    hub.lock_recover().ready();
    let mut swarm_startup_sent = false;
    let mut recent_text = String::new();
    let mut buffer = [0_u8; 16 * 1024];
    let exit_code = 'session: loop {
        for _ in 0..64 {
            match commands.try_recv() {
                Ok(PtyCommand::Input(bytes)) => {
                    if let Err(error) = backend.write_bytes(&bytes) {
                        hub.lock_recover().error(error.to_string());
                    }
                }
                Ok(PtyCommand::Resize(size)) => {
                    if let Err(error) = backend.resize(size) {
                        hub.lock_recover().error(error.to_string());
                    }
                }
                Ok(PtyCommand::Close) => break 'session None,
                Err(std_mpsc::TryRecvError::Empty) => break,
                Err(std_mpsc::TryRecvError::Disconnected) => break 'session None,
            }
        }
        match backend.poll_read(&mut buffer) {
            Ok(0) => {}
            Ok(count) => {
                let bytes = buffer[..count].to_vec();
                recent_text.push_str(&String::from_utf8_lossy(&bytes));
                if recent_text.len() > 64 * 1024 {
                    let boundary = recent_text.len() - 64 * 1024;
                    let boundary = recent_text
                        .char_indices()
                        .find_map(|(index, _)| (index >= boundary).then_some(index))
                        .unwrap_or(recent_text.len());
                    recent_text.drain(..boundary);
                }
                hub.lock_recover().output(bytes);
                if !swarm_startup_sent && kimi_terminal::kimi_cli_is_ready(&recent_text) {
                    swarm_startup_sent = true;
                    if let Err(error) = backend.write_bytes(kimi_terminal::KIMI_SWARM_STARTUP_INPUT)
                    {
                        hub.lock_recover().error(error.to_string());
                    }
                }
            }
            Err(error) if error.is_closed() => break backend.try_wait().ok().flatten(),
            Err(error) => {
                hub.lock_recover().error(error.to_string());
                break backend.try_wait().ok().flatten();
            }
        }
        if backend.is_closed() {
            break backend.try_wait().ok().flatten();
        }
        if let Ok(Some(code)) = backend.try_wait() {
            break Some(code);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(backend);
    hub.lock_recover().exit(exit_code);
}

struct KimiRegistry {
    sessions: Mutex<HashMap<KimiKey, Arc<KimiSession>>>,
    creation: tokio::sync::Mutex<()>,
}

impl Default for KimiRegistry {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            creation: tokio::sync::Mutex::new(()),
        }
    }
}

impl KimiRegistry {
    fn lookup_live(&self, key: &KimiKey) -> Option<Arc<KimiSession>> {
        self.sessions
            .lock_recover()
            .get(key)
            .cloned()
            .filter(|session| !session.is_exited())
    }

    fn has_capacity(&self, key: &KimiKey) -> bool {
        let mut sessions = self.sessions.lock_recover();
        sessions.retain(|_, session| !session.is_exited());
        sessions.contains_key(key) || sessions.len() < MAX_KIMI_SESSIONS
    }

    fn take(&self, key: &KimiKey) -> Option<Arc<KimiSession>> {
        self.sessions.lock_recover().remove(key)
    }

    async fn session_with_factory<F>(
        &self,
        key: KimiKey,
        fresh: bool,
        factory: F,
    ) -> ApiResult<Arc<KimiSession>>
    where
        F: std::future::Future<Output = ApiResult<Arc<KimiSession>>>,
    {
        let _creation = self.creation.lock().await;
        if !fresh && let Some(session) = self.lookup_live(&key) {
            return Ok(session);
        }
        if !self.has_capacity(&key) {
            return Err(ApiError::too_many("at most four Kimi sessions are allowed"));
        }
        if fresh && let Some(session) = self.take(&key) {
            session.close();
        }
        let session = factory.await?;
        if !fresh && let Some(session) = self.lookup_live(&key) {
            return Ok(session);
        }
        if fresh && let Some(session) = self.take(&key) {
            session.close();
        }
        if !self.has_capacity(&key) {
            return Err(ApiError::too_many("at most four Kimi sessions are allowed"));
        }
        self.sessions.lock_recover().insert(key, session.clone());
        Ok(session)
    }

    async fn session(
        &self,
        app: &Arc<Mutex<App>>,
        key: KimiKey,
        fresh: bool,
    ) -> ApiResult<Arc<KimiSession>> {
        let context_key = key.clone();
        self.session_with_factory(key.clone(), fresh, async move {
            let context = worker::prepare_kimi_context(app, context_key.clone())
                .await
                .map_err(|error| {
                    ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "kimi_context_failed",
                        error.to_string(),
                    )
                })?;
            let config = {
                let app = app.lock_recover();
                kimi_terminal::kimi_pty_config(
                    &app.cfg,
                    &context,
                    &key.workspace_root,
                    fresh,
                    TerminalSize::new(100, 32),
                )
                .map_err(ApiError::internal)?
            };
            KimiSession::start(config).map_err(ApiError::internal)
        })
        .await
    }

    fn close(&self, key: &KimiKey) {
        if let Some(session) = self.take(key) {
            session.close();
        }
    }

    fn shutdown(&self) {
        let sessions = std::mem::take(&mut *self.sessions.lock_recover());
        for (_, session) in sessions {
            session.close();
        }
    }
}

async fn prepare_kimi_session(
    state: &WebState,
    owner: &str,
    repo: &str,
    number: i64,
    fresh: bool,
) -> ApiResult<(KimiKey, Arc<KimiSession>)> {
    if !state.kimi_enabled {
        return Err(ApiError::not_found("Web Kimi is disabled"));
    }
    let repo = repo_name(owner, repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let key = {
        let app = state.app.lock_recover();
        KimiKey::new(
            app.cfg.active_profile.clone(),
            repo,
            number,
            0,
            &app.cfg.kimi_workspace_root_path(),
        )
    };
    let session = state.kimi.session(&state.app, key.clone(), fresh).await?;
    Ok((key, session))
}

#[derive(Debug, Deserialize)]
struct KimiQuery {
    fresh: Option<String>,
}

fn kimi_fresh(value: Option<&str>) -> ApiResult<bool> {
    match value {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(ApiError::bad_request("fresh must be 0 or 1")),
    }
}

#[derive(Debug, Deserialize)]
struct KimiPrepareRequest {
    fresh: bool,
}

async fn kimi_prepare(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    body: Result<Json<KimiPrepareRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<StatusCode> {
    let Json(body) = body.map_err(|error| ApiError::bad_request(error.body_text()))?;
    prepare_kimi_session(&state, &owner, &repo, number, body.fresh).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn kimi_ws(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    Query(query): Query<KimiQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !state.kimi_enabled {
        return Err(ApiError::not_found("Web Kimi is disabled"));
    }
    if !same_origin(&headers) {
        return Err(ApiError::forbidden("cross-origin WebSocket rejected"));
    }
    let fresh = kimi_fresh(query.fresh.as_deref())?;
    let (key, session) = prepare_kimi_session(&state, &owner, &repo, number, fresh).await?;
    Ok(upgrade
        .max_message_size(MAX_BODY_BYTES)
        .max_frame_size(MAX_KIMI_INPUT)
        .on_upgrade(move |socket| async move {
            stream_kimi(state, key, session, socket).await;
        }))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum KimiClientControl {
    Resize { cols: u16, rows: u16 },
    Close,
}

fn valid_terminal_size(cols: u16, rows: u16) -> bool {
    (20..=500).contains(&cols) && (2..=200).contains(&rows)
}

fn control_json(kind: &str, text: Option<String>, code: Option<u32>) -> String {
    let mut value = json!({"type": kind});
    if let Some(text) = text {
        value["text"] = Value::String(text);
    }
    if let Some(code) = code {
        value["code"] = json!(code);
    }
    value.to_string()
}

async fn send_pty_event(socket: &mut WebSocket, event: PtyEvent) -> bool {
    let message = match event {
        PtyEvent::Output(bytes) => Message::Binary(bytes.into()),
        PtyEvent::Ready => Message::Text(control_json("ready", None, None).into()),
        PtyEvent::Exit(code) => Message::Text(control_json("exit", None, code).into()),
        PtyEvent::Error(error) => Message::Text(control_json("error", Some(error), None).into()),
    };
    socket.send(message).await.is_ok()
}

fn continue_after_replay_event(sent: bool, event: &PtyEvent) -> bool {
    sent && !matches!(event, PtyEvent::Exit(_))
}

async fn stream_kimi(
    state: WebState,
    key: KimiKey,
    session: Arc<KimiSession>,
    mut socket: WebSocket,
) {
    let (mut events, replay, status) = session.attach();
    for chunk in replay {
        if !send_pty_event(&mut socket, PtyEvent::Output(chunk)).await {
            return;
        }
    }
    for event in status {
        let sent = send_pty_event(&mut socket, event.clone()).await;
        if !continue_after_replay_event(sent, &event) {
            return;
        }
    }
    let mut shutdown = state.shutdown_tx.subscribe();
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        if bytes.len() > MAX_KIMI_INPUT {
                            let _ = send_pty_event(&mut socket, PtyEvent::Error("terminal input frame is too large".into())).await;
                            break;
                        }
                        if let Err(error) = session.input(bytes.to_vec()) {
                            let _ = send_pty_event(&mut socket, PtyEvent::Error(error)).await;
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<KimiClientControl>(&text) {
                            Ok(KimiClientControl::Resize { cols, rows }) if valid_terminal_size(cols, rows) => {
                                if let Err(error) = session.resize(TerminalSize::new(cols, rows)) {
                                    let _ = send_pty_event(&mut socket, PtyEvent::Error(error)).await;
                                }
                            }
                            Ok(KimiClientControl::Resize { .. }) => {
                                let _ = send_pty_event(&mut socket, PtyEvent::Error("invalid terminal dimensions".into())).await;
                            }
                            Ok(KimiClientControl::Close) => {
                                state.kimi.close(&key);
                                break;
                            }
                            Err(_) => {
                                let _ = send_pty_event(&mut socket, PtyEvent::Error("invalid terminal control message".into())).await;
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            event = events.recv() => {
                match event {
                    Ok(event) => {
                        let is_exit = matches!(event, PtyEvent::Exit(_));
                        if !send_pty_event(&mut socket, event).await || is_exit {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = send_pty_event(&mut socket, PtyEvent::Error("terminal output overflow; reconnect to replay recent output".into())).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

fn router(state: WebState, dist: Option<PathBuf>) -> Router {
    let protected = Router::new()
        .route("/api/v1/session", delete(logout))
        .route("/api/v1/bootstrap", get(bootstrap))
        .route("/api/v1/workbench/prs", get(workbench_prs))
        .route(
            "/api/v1/prs",
            get(list_prs)
                .patch(mutations::patch_prs)
                .delete(mutations::delete_local_prs),
        )
        .route(
            "/api/v1/prs/copy-profile",
            post(mutations::copy_prs_to_profile),
        )
        .route("/api/v1/prs/import", post(mutations::import_pr))
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}",
            get(pr_detail).patch(mutations::patch_pr),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/refresh",
            post(mutations::refresh_pr),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review",
            post(mutations::run_review),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review/run",
            get(review::get_run),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review/messages",
            get(review::get_messages),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review/interactions",
            post(review::post_interaction),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review/markdown",
            get(review_markdown),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/diff/{file_index}",
            get(pr_diff),
        )
        .route("/api/v1/prs/{owner}/{repo}/{number}/kimi", get(kimi_ws))
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/kimi/prepare",
            post(kimi_prepare),
        )
        .route("/api/v1/refresh", post(refresh_all))
        .route("/api/v1/sync", post(sync))
        .route("/api/v1/sync-assigned", post(sync_assigned))
        .route("/api/v1/profile", post(switch_profile))
        .route("/api/v1/avatars/{name}", get(avatar_api::user_avatar))
        .route("/api/v1/avatars/{kind}/{name}", get(avatar_api::avatar))
        .route("/api/v1/inbox", get(inbox::inbox))
        .route("/api/v1/inbox/refresh", post(refresh_inbox))
        .route("/api/v1/inbox/read-all", post(mark_all_notifications_read))
        .route(
            "/api/v1/inbox/{thread_id}/preview",
            get(inbox::notification_preview).post(inbox::request_notification_preview),
        )
        .route(
            "/api/v1/inbox/{thread_id}/read",
            post(mark_notification_read),
        )
        .route(
            "/api/v1/inbox/{thread_id}/add-review",
            post(inbox::inbox_add_review),
        )
        .route("/api/v1/events", get(events_ws))
        .route("/api/{*path}", any(api_not_found))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));
    let router = Router::new()
        .route("/api/v1/session", post(login))
        .merge(protected)
        .with_state(state)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(security_headers));
    match dist {
        Some(dist) => {
            let index = dist.join("index.html");
            router.fallback_service(ServeDir::new(dist).not_found_service(ServeFile::new(index)))
        }
        None => router.fallback(|| async { StatusCode::NOT_FOUND }),
    }
}

#[cfg(unix)]
async fn shutdown_signal() -> std::io::Result<()> {
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = sigterm.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

async fn embedded_shutdown(mut shutdown: watch::Receiver<bool>) -> std::io::Result<()> {
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        if shutdown.changed().await.is_err() {
            return Ok(());
        }
    }
}

async fn serve_with_shutdown<F>(
    state: WebState,
    dist: Option<PathBuf>,
    listener: tokio::net::TcpListener,
    shutdown: F,
) -> std::io::Result<()>
where
    F: std::future::Future<Output = std::io::Result<()>>,
{
    let result = {
        let server = axum::serve(
            listener,
            router(state.clone(), dist).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future();
        tokio::pin!(server);
        tokio::select! {
            result = &mut server => result,
            result = shutdown => result,
        }
    };
    let _ = state.shutdown_tx.send(true);
    state.kimi.shutdown();
    result
}

pub(crate) struct EmbeddedServer {
    state: WebState,
    address: SocketAddr,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl EmbeddedServer {
    pub(crate) fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub(crate) fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error.lock_recover().clone()
    }

    pub(crate) fn forward(&self, msg: Msg) {
        process_worker_message(&self.state, msg);
    }

    pub(crate) fn stop(mut self) -> anyhow::Result<()> {
        self.stop_inner()
    }

    fn stop_inner(&mut self) -> anyhow::Result<()> {
        let _ = self.state.shutdown_tx.send(true);
        self.state.kimi.shutdown();
        if let Some(thread) = self.thread.take() {
            match thread.join() {
                Ok(result) => result?,
                Err(_) => anyhow::bail!("embedded web server thread panicked"),
            }
        }
        Ok(())
    }
}

impl Drop for EmbeddedServer {
    fn drop(&mut self) {
        let _ = self.stop_inner();
    }
}

pub(crate) fn start_embedded(
    app: Arc<Mutex<App>>,
    cmd_tx: UnboundedSender<Cmd>,
    bind: IpAddr,
    port: u16,
    token: String,
    enable_kimi: bool,
) -> anyhow::Result<EmbeddedServer> {
    let dist = webui_dist()?;
    start_embedded_with_dist(app, cmd_tx, bind, port, token, enable_kimi, Some(dist))
}

fn start_embedded_with_dist(
    app: Arc<Mutex<App>>,
    cmd_tx: UnboundedSender<Cmd>,
    bind: IpAddr,
    port: u16,
    token: String,
    enable_kimi: bool,
    dist: Option<PathBuf>,
) -> anyhow::Result<EmbeddedServer> {
    anyhow::ensure!(
        valid_bind(bind),
        "bind address must be loopback or Tailscale"
    );
    validate_token(&token)?;
    let std_listener = std::net::TcpListener::bind(SocketAddr::new(bind, port))?;
    let address = std_listener.local_addr()?;
    std_listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = {
        let _runtime = runtime.enter();
        tokio::net::TcpListener::from_std(std_listener)?
    };
    let state = WebState::new(app, cmd_tx, token, enable_kimi);
    let error = Arc::new(Mutex::new(None));
    let server_state = state.clone();
    let server_error = error.clone();
    let thread = std::thread::Builder::new()
        .name("pr-desk-embedded-web".into())
        .spawn(move || {
            runtime.block_on(async move {
                let shutdown = embedded_shutdown(server_state.shutdown_tx.subscribe());
                let result = serve_with_shutdown(server_state, dist, listener, shutdown).await;
                if let Err(error) = &result {
                    *server_error.lock_recover() = Some(error.to_string());
                }
                result
            })
        })?;
    Ok(EmbeddedServer {
        state,
        address,
        error,
        thread: Some(thread),
    })
}

pub(crate) fn run(
    cfg: Config,
    db: Db,
    cfg_path: PathBuf,
    bind: IpAddr,
    port: u16,
    enable_web_kimi: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_bind(bind),
        "bind address must be loopback or Tailscale"
    );
    anyhow::ensure!(port != 0, "port must be between 1 and 65535");
    let token = load_token()?;
    let dist = webui_dist()?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let app = Arc::new(Mutex::new(App::new(cfg, db)));
        {
            let mut app_guard = app.lock_recover();
            let rows = app_guard.db.list_prs(list_sources(&app_guard.cfg))?;
            app_guard.total = rows.len();
            app_guard.rows = rows;
            crate::state::recompute_flat(&mut app_guard);
        }
        let (msg_tx, msg_rx) = std_mpsc::channel();
        let (cmd_tx, worker_handle) = worker::spawn_headless(app.clone(), msg_tx, cfg_path);
        let state = WebState::new(app, cmd_tx, token, enable_web_kimi);
        let stop = Arc::new(AtomicBool::new(false));
        let event_state = state.clone();
        let event_stop = stop.clone();
        let event_thread = std::thread::Builder::new()
            .name("pr-desk-web-events".into())
            .spawn(move || {
                while !event_stop.load(Ordering::Acquire) {
                    match msg_rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(msg) => process_worker_message(&event_state, msg),
                        Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                while let Ok(msg) = msg_rx.try_recv() {
                    process_worker_message(&event_state, msg);
                }
            })?;
        let address = SocketAddr::new(bind, port);
        let listener = tokio::net::TcpListener::bind(address).await?;
        tracing::info!("PR Desk Web listening on http://{address}");
        begin_operation(&state, Operation::Refresh, None)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        begin_operation(&state, Operation::Sync, None)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        let auto_state = state.clone();
        let auto = tokio::spawn(async move {
            loop {
                let minutes = auto_state.app.lock_recover().cfg.poll_interval_min;
                tokio::time::sleep(Duration::from_secs(
                    normalize_poll_interval_min(minutes) * 60,
                ))
                .await;
                let _ = begin_operation(&auto_state, Operation::Sync, None);
            }
        });
        let result =
            serve_with_shutdown(state.clone(), Some(dist), listener, shutdown_signal()).await;
        auto.abort();
        let _ = auto.await;
        stop.store(true, Ordering::Release);
        let _ = state.cmd_tx.send(Cmd::Shutdown);
        let _ = worker_handle.join();
        let _ = event_thread.join();
        result.map_err(anyhow::Error::from)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use pr_desk_rs::workbench::{NotificationPreviewData, ViewError};
    use tower::ServiceExt;

    const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    struct Fixture {
        state: WebState,
        cmd_rx: tokio::sync::mpsc::UnboundedReceiver<Cmd>,
        cookie: String,
    }

    fn test_fixture() -> Fixture {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let state = WebState::new(app, cmd_tx, TEST_TOKEN.into(), false);
        let cookie = format!("{COOKIE_NAME}={}", state.cookie_value);
        Fixture {
            state,
            cmd_rx,
            cookie,
        }
    }

    fn request(method: Method, uri: &str, body: String) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(HOST, "localhost")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }

    fn authenticated(fixture: &Fixture, method: Method, uri: &str, body: Value) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(HOST, "localhost")
            .header(COOKIE, &fixture.cookie)
            .header("content-type", "application/json");
        if !matches!(method, Method::GET | Method::HEAD) {
            builder = builder.header(ORIGIN, "http://localhost");
        }
        builder.body(Body::from(body.to_string())).unwrap()
    }

    fn authenticated_for_profile(
        fixture: &Fixture,
        method: Method,
        uri: &str,
        body: Value,
        profile: &str,
    ) -> Request<Body> {
        let mut request = authenticated(fixture, method, uri, body);
        request
            .headers_mut()
            .insert(PROFILE_HEADER, HeaderValue::from_str(profile).unwrap());
        request
    }

    fn assert_review_interaction_command(command: Cmd) {
        let command = match command {
            Cmd::Scoped { command, .. } => *command,
            other => other,
        };
        assert!(matches!(command, Cmd::RunReviewInteraction { .. }));
    }

    async fn response_json(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn insert_pr(fixture: &Fixture, number: i64) {
        fixture
            .state
            .app
            .lock_recover()
            .db
            .upsert_pr(&json!({
                "repo": "o/r",
                "number": number,
                "title": format!("PR {number}"),
                "author": "octocat",
                "url": format!("https://github.com/o/r/pull/{number}"),
                "head_sha": "head-1",
                "status": "pending",
                "updated_at": "2026-01-01T00:00:00Z",
                "source": "inbox"
            }))
            .unwrap();
    }

    #[tokio::test]
    async fn kimi_prepare_requires_authentication_and_same_origin() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        let path = "/api/v1/prs/o/r/1/kimi/prepare";

        let unauthenticated = app
            .clone()
            .oneshot(request(
                Method::POST,
                path,
                json!({"fresh": false}).to_string(),
            ))
            .await
            .unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response_json(unauthenticated).await["code"], "unauthorized");

        let mut cross_origin = authenticated(&fixture, Method::POST, path, json!({"fresh": false}));
        cross_origin
            .headers_mut()
            .insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        let cross_origin = app.oneshot(cross_origin).await.unwrap();
        assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);
        assert_eq!(response_json(cross_origin).await["code"], "forbidden");
    }

    #[tokio::test]
    async fn kimi_prepare_rejects_disabled_and_invalid_bodies() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        let path = "/api/v1/prs/o/r/1/kimi/prepare";

        let disabled = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                path,
                json!({"fresh": false}),
            ))
            .await
            .unwrap();
        assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
        let disabled = response_json(disabled).await;
        assert_eq!(disabled["code"], "not_found");
        assert_eq!(disabled["error"], "Web Kimi is disabled");

        for body in [json!({"fresh": 1}), json!({"fresh": "0"}), json!({})] {
            let response = app
                .clone()
                .oneshot(authenticated(&fixture, Method::POST, path, body))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response_json(response).await["code"], "bad_request");
        }

        let mut malformed = request(Method::POST, path, "{\"fresh\":".into());
        let headers = malformed.headers_mut();
        headers.insert(COOKIE, HeaderValue::from_str(&fixture.cookie).unwrap());
        headers.insert(ORIGIN, HeaderValue::from_static("http://localhost"));
        let malformed = app.oneshot(malformed).await.unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(malformed).await["code"], "bad_request");
    }

    #[tokio::test]
    async fn kimi_prepare_validates_pr_and_reuses_profile_workspace_session() {
        let mut fixture = test_fixture();
        fixture.state.kimi_enabled = true;
        insert_pr(&fixture, 68886);
        let key = {
            let mut app = fixture.state.app.lock_recover();
            app.cfg.active_profile = "test-profile".into();
            app.cfg.kimi_workspace_root = std::env::temp_dir()
                .join("pr-desk-web-prepare-test")
                .to_string_lossy()
                .into_owned();
            KimiKey::new(
                app.cfg.active_profile.clone(),
                "o/r".into(),
                68886,
                0,
                &app.cfg.kimi_workspace_root_path(),
            )
        };
        let existing = inert_kimi_session(false);
        fixture
            .state
            .kimi
            .sessions
            .lock_recover()
            .insert(key.clone(), existing.clone());
        let app = router(fixture.state.clone(), None);

        let prepared = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/o/r/68886/kimi/prepare",
                json!({"fresh": false}),
            ))
            .await
            .unwrap();
        assert_eq!(prepared.status(), StatusCode::NO_CONTENT);
        assert!(
            axum::body::to_bytes(prepared.into_body(), 1024)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(Arc::ptr_eq(
            &fixture.state.kimi.lookup_live(&key).unwrap(),
            &existing
        ));

        for (path, status) in [
            ("/api/v1/prs/o/r/999/kimi/prepare", StatusCode::NOT_FOUND),
            ("/api/v1/prs/o/r/0/kimi/prepare", StatusCode::BAD_REQUEST),
            (
                "/api/v1/prs/bad!/r/68886/kimi/prepare",
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(authenticated(
                    &fixture,
                    Method::POST,
                    path,
                    json!({"fresh": false}),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{path}");
        }

        assert_eq!(kimi_fresh(None).unwrap(), false);
        assert_eq!(kimi_fresh(Some("0")).unwrap(), false);
        assert_eq!(kimi_fresh(Some("1")).unwrap(), true);
        assert!(kimi_fresh(Some("true")).is_err());
    }

    #[test]
    fn token_bind_and_origin_validation_reject_unsafe_inputs() {
        assert!(validate_token(TEST_TOKEN).is_ok());
        assert!(validate_token("short").is_err());
        for ip in [
            "127.0.0.1",
            "127.8.9.10",
            "::1",
            "100.64.0.1",
            "100.127.255.254",
            "fd7a:115c:a1e0:1234::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(
                valid_bind(ip.parse().unwrap()),
                "expected {ip} to be allowed"
            );
        }
        for ip in [
            "0.0.0.0",
            "192.168.1.2",
            "100.63.255.255",
            "100.128.0.1",
            "fd7a:115c:a1e1::1",
            "::",
        ] {
            assert!(
                !valid_bind(ip.parse().unwrap()),
                "expected {ip} to be rejected"
            );
        }

        let headers = HeaderMap::from_iter([
            (HOST, HeaderValue::from_static("localhost:8787")),
            (ORIGIN, HeaderValue::from_static("http://localhost:8787")),
        ]);
        assert!(same_origin(&headers));
        let mut cross = headers.clone();
        cross.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert!(!same_origin(&cross));
        let mut null = headers.clone();
        null.insert(ORIGIN, HeaderValue::from_static("null"));
        assert!(!same_origin(&null));
        let mut missing = headers.clone();
        missing.remove(ORIGIN);
        assert!(!same_origin(&missing));
    }

    #[tokio::test]
    async fn login_auth_security_headers_logout_and_throttling_work() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);

        let denied = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/bootstrap", String::new()))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        let no_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/session")
                    .header(HOST, "localhost")
                    .header(AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);

        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/session")
                    .header(HOST, "localhost")
                    .header(ORIGIN, "http://localhost")
                    .header(AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::NO_CONTENT);
        let set_cookie = login.headers()[SET_COOKIE].to_str().unwrap();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        assert!(!set_cookie.contains(TEST_TOKEN));

        let ok = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/bootstrap",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers()["x-content-type-options"], "nosniff");
        assert_eq!(ok.headers()["x-frame-options"], "DENY");
        assert_eq!(ok.headers()["cache-control"], "no-store");
        assert!(
            ok.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        let bootstrap = response_json(ok).await;
        assert_eq!(bootstrap["active_profile"], "local");
        assert_eq!(bootstrap["kimi_enabled"], false);
        assert!(bootstrap["profiles"].is_array());

        let cross = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/api/v1/prs/o/r/1")
                    .header(HOST, "localhost")
                    .header(ORIGIN, "https://evil.example")
                    .header(COOKIE, &fixture.cookie)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross.status(), StatusCode::FORBIDDEN);

        let logout = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::DELETE,
                "/api/v1/session",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::NO_CONTENT);
        assert!(
            logout.headers()[SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );

        let throttle_fixture = test_fixture();
        let throttle_app = router(throttle_fixture.state.clone(), None);
        for _ in 0..LOGIN_MAX_FAILURES {
            let failed = throttle_app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v1/session")
                        .header(HOST, "localhost")
                        .header(ORIGIN, "http://localhost")
                        .header(AUTHORIZATION, "Bearer definitely-wrong")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(failed.status(), StatusCode::UNAUTHORIZED);
        }
        let limited = throttle_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/session")
                    .header(HOST, "localhost")
                    .header(ORIGIN, "http://localhost")
                    .header(AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn request_body_limit_is_enforced_before_json_processing() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        let body = json!({"url": "x".repeat(MAX_BODY_BYTES + 1)}).to_string();
        let response = app
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/import",
                Value::String(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn detail_list_and_diff_pagination_match_native_shapes() {
        let fixture = test_fixture();
        insert_pr(&fixture, 7);
        let diff = "diff --git a/a.txt b/a.txt\nindex 111..222 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n-old\n+new\n same\ndiff --git a/b.txt b/b.txt\nnew file mode 100644\n--- /dev/null\n+++ b/b.txt\n@@ -0,0 +1 @@\n+second\n";
        let extras = json!({
            "reviews": [{"author": "reviewer", "submitted_at": "2026-01-01T00:00:00Z", "body": "looks good"}],
            "check_runs": [{"name": "test", "status": "completed", "conclusion": "success"}]
        })
        .to_string();
        {
            let app = fixture.state.app.lock_recover();
            app.db.put_diff_for_head("o/r", 7, "head-1", diff).unwrap();
            app.db
                .upsert_local_review_scoped(
                    "",
                    0,
                    &json!({
                        "repo": "o/r", "number": 7, "head_sha": "head-1",
                        "score": 8.5, "summary": "solid", "reviewed_at": "2026-01-02T00:00:00Z",
                        "scoring_version": "v1"
                    }),
                )
                .unwrap();
            app.db
                .conn
                .execute(
                    "UPDATE prs SET extras_detail=?1, ci_status='success', ci_head_sha='head-1', importance_score=7.5, importance_method='rules', importance_factors='[]' WHERE repo='o/r' AND number=7",
                    rusqlite::params![extras],
                )
                .unwrap();
        }
        let app = router(fixture.state.clone(), None);

        let list = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        let rows = response_json(list).await;
        assert_eq!(rows.as_array().unwrap().len(), 1);
        for field in [
            "repo",
            "number",
            "title",
            "author",
            "url",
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
            "source",
            "author_orgs",
            "assignees",
            "score",
            "size_label",
            "additions",
            "deletions",
            "importance_score",
            "head_sha",
        ] {
            assert!(rows[0].get(field).is_some(), "missing row field {field}");
        }
        assert_eq!(rows[0]["priority_label"], "");

        let workbench = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/workbench/prs",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(workbench.status(), StatusCode::OK);
        let workbench = response_json(workbench).await;
        assert_eq!(workbench["view"]["load"], "ready");
        assert_eq!(workbench["view"]["content"], "complete");
        assert_eq!(workbench["rows"].as_array().unwrap().len(), 1);
        fixture.state.app.lock_recover().gh_refreshing = true;
        let refreshing = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/workbench/prs",
                Value::Null,
            ))
            .await
            .unwrap();
        let refreshing = response_json(refreshing).await;
        assert_eq!(refreshing["view"]["load"], "loading");
        assert_eq!(refreshing["view"]["pending"], true);
        assert_eq!(refreshing["view"]["content"], "complete");
        fixture.state.app.lock_recover().gh_refreshing = false;

        let detail = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/7",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(detail.status(), StatusCode::OK);
        let detail = response_json(detail).await;
        assert_eq!(detail["repo"], "o/r");
        assert_eq!(detail["head_sha"], "head-1");
        assert_eq!(detail["has_diff"], true);
        assert_eq!(detail["convo"][0]["kind"], "review");
        assert_eq!(detail["convo"][0]["timestamp"], "2026-01-01T00:00:00Z");
        assert_eq!(detail["status"], "pending");
        assert_eq!(detail["priority_label"], "");
        assert_eq!(detail["checks"][0]["name"], "test");
        assert_eq!(detail["checks"][0]["status"], "completed");
        assert_eq!(detail["checks"][0]["conclusion"], "success");
        assert_eq!(detail["checks"][0]["normalized"], "success");
        assert_eq!(detail["files"][0]["path"], "a.txt");
        assert_eq!(detail["review"]["has"], true);
        assert_eq!(detail["importance"]["score"], 7.5);
        assert_eq!(detail["view"]["content"], "complete");
        assert_eq!(
            detail["sections"]["checks"]["data"][0]["normalized"],
            "success"
        );
        assert_eq!(
            detail["sections"]["conversation"]["data"][0]["timestamp"],
            "2026-01-01T00:00:00Z"
        );

        let markdown = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/7/review/markdown",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(markdown.status(), StatusCode::OK);
        let markdown = response_json(markdown).await;
        assert_eq!(markdown["head_sha"], "head-1");
        assert!(
            markdown["markdown"]
                .as_str()
                .unwrap()
                .contains("Review: o/r#7")
        );
        assert!(
            markdown["markdown"]
                .as_str()
                .unwrap()
                .contains("Score: 8.5/10")
        );
        insert_pr(&fixture, 8);
        let no_review = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/8/review/markdown",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(no_review.status(), StatusCode::NOT_FOUND);

        let page = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/7/diff/0?offset=1&limit=2",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let page = response_json(page).await;
        assert_eq!(page["path"], "a.txt");
        assert_eq!(page["offset"], 1);
        assert_eq!(page["limit"], 2);
        assert_eq!(page["total"], crate::state::parse_diff(diff)[0].lines.len());
        assert_eq!(page["lines"].as_array().unwrap().len(), 2);
        assert!(page["lines"][0]["kind"].is_string());
        assert!(page["lines"][0]["number"].is_number());

        for uri in [
            "/api/v1/prs/o/r/7/diff/99",
            "/api/v1/prs/o/r/7/diff/not-a-number",
            "/api/v1/prs/o/r/999",
        ] {
            let response = app
                .clone()
                .oneshot(authenticated(&fixture, Method::GET, uri, Value::Null))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }
        let invalid_limit = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/7/diff/0?limit=1001",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(invalid_limit.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn copy_and_delete_enforce_profile_rules_and_use_existing_side_effects() {
        let mut fixture = test_fixture();
        insert_pr(&fixture, 1);
        insert_pr(&fixture, 2);
        fixture.state.app.lock_recover().cfg.sync_token = "sync-token".into();
        let app = router(fixture.state.clone(), None);

        let same_profile = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/copy-profile",
                json!({"target": "local", "keys": [{"repo": "o/r", "number": 1}]}),
            ))
            .await
            .unwrap();
        assert_eq!(same_profile.status(), StatusCode::BAD_REQUEST);

        let copied = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/copy-profile",
                json!({"target": "default", "keys": [{"repo": "o/r", "number": 1}]}),
            ))
            .await
            .unwrap();
        assert_eq!(copied.status(), StatusCode::ACCEPTED);
        match fixture.cmd_rx.try_recv().unwrap() {
            Cmd::Scoped { scope, command } => {
                assert_eq!(scope, pr_desk_rs::workbench::MutationScope::new("local", 1));
                match *command {
                    Cmd::CopyToProfile { target, keys } => {
                        assert_eq!(target, "default");
                        assert_eq!(keys, vec![("o/r".into(), 1)]);
                    }
                    _ => panic!("unexpected scoped command"),
                }
            }
            _ => panic!("unexpected command"),
        }

        let missing = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/copy-profile",
                json!({"target": "default", "keys": [{"repo": "o/r", "number": 999}]}),
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        let mut events = fixture.state.events.tx.subscribe();
        let deleted = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::DELETE,
                "/api/v1/prs",
                json!({"keys": [{"repo": "o/r", "number": 1}]}),
            ))
            .await
            .unwrap();
        assert_eq!(deleted.status(), StatusCode::OK);
        assert_eq!(response_json(deleted).await["deleted"], 1);
        {
            let app = fixture.state.app.lock_recover();
            assert!(!app.db.pr_exists("o/r", 1).unwrap());
            assert!(app.db.is_tombstoned("o/r", 1).unwrap());
        }
        assert_eq!(events.recv().await.unwrap().kind, "rows_changed");
        assert_eq!(events.recv().await.unwrap().kind, "pr_changed");

        fixture.state.app.lock_recover().cfg.active_profile = "default".into();
        let forbidden = app
            .oneshot(authenticated(
                &fixture,
                Method::DELETE,
                "/api/v1/prs",
                json!({"keys": [{"repo": "o/r", "number": 2}]}),
            ))
            .await
            .unwrap();
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
        assert!(
            fixture
                .state
                .app
                .lock_recover()
                .db
                .pr_exists("o/r", 2)
                .unwrap()
        );
    }

    #[tokio::test]
    async fn mutation_profile_header_rejects_stale_aba_without_losing_compatibility() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        let app = router(fixture.state.clone(), None);
        let path = "/api/v1/prs/o/r/1";

        let matched = app
            .clone()
            .oneshot(authenticated_for_profile(
                &fixture,
                Method::PATCH,
                path,
                json!({"priority": 2}),
                "local",
            ))
            .await
            .unwrap();
        assert_eq!(matched.status(), StatusCode::OK);
        fixture.state.app.lock_recover().cfg.active_profile = "default".into();

        let stale = app
            .clone()
            .oneshot(authenticated_for_profile(
                &fixture,
                Method::PATCH,
                path,
                json!({"priority": 3}),
                "local",
            ))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(response_json(stale).await["code"], "profile_mismatch");
        assert_eq!(
            fixture
                .state
                .app
                .lock_recover()
                .db
                .get_pr_full("o/r", 1)
                .unwrap()
                .unwrap()["priority"],
            2
        );

        let current = app
            .clone()
            .oneshot(authenticated_for_profile(
                &fixture,
                Method::PATCH,
                path,
                json!({"priority": 3}),
                "default",
            ))
            .await
            .unwrap();
        assert_eq!(current.status(), StatusCode::OK);
        let legacy = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                path,
                json!({"priority": 1}),
            ))
            .await
            .unwrap();
        assert_eq!(legacy.status(), StatusCode::OK);

        let mut duplicated = authenticated_for_profile(
            &fixture,
            Method::PATCH,
            path,
            json!({"priority": 2}),
            "default",
        );
        duplicated
            .headers_mut()
            .append(PROFILE_HEADER, HeaderValue::from_static("default"));
        let duplicated = app.oneshot(duplicated).await.unwrap();
        assert_eq!(duplicated.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn mutation_generation_header_rejects_aba_without_db_writes() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        let app = router(fixture.state.clone(), None);
        let path = "/api/v1/prs/o/r/1";
        let with_generation = |generation: u64| {
            let mut request = authenticated_for_profile(
                &fixture,
                Method::PATCH,
                path,
                json!({"priority": 2}),
                "local",
            );
            request.headers_mut().insert(
                GENERATION_HEADER,
                HeaderValue::from_str(&generation.to_string()).unwrap(),
            );
            request
        };

        let accepted = app.clone().oneshot(with_generation(1)).await.unwrap();
        assert_eq!(accepted.status(), StatusCode::OK);
        fixture.state.app.lock_recover().profile_generation = 3;
        let rejected = app.clone().oneshot(with_generation(1)).await.unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        assert_eq!(response_json(rejected).await["code"], "generation_mismatch");
        assert_eq!(
            fixture
                .state
                .app
                .lock_recover()
                .db
                .get_pr_full("o/r", 1)
                .unwrap()
                .unwrap()["priority"],
            2
        );
        let current = app.oneshot(with_generation(3)).await.unwrap();
        assert_eq!(current.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn notification_preview_uses_worker_and_reports_added_and_section_states() {
        let mut fixture = test_fixture();
        insert_pr(&fixture, 7);
        process_worker_message(
            &fixture.state,
            Msg::InboxRows(vec![
                json!({
                    "id": "123", "repo": "o/r", "number": 7, "title": "Fix",
                    "kind": "PullRequest", "url": "https://github.com/o/r/pull/7", "state": "open"
                }),
                json!({
                    "id": "124", "repo": "o/r", "title": "Issue",
                    "kind": "Issue", "url": "https://github.com/o/r/issues/8", "state": "open"
                }),
            ]),
        );
        let app = router(fixture.state.clone(), None);
        let inbox = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox",
                Value::Null,
            ))
            .await
            .unwrap();
        let inbox = response_json(inbox).await;
        assert_eq!(inbox["rows"][0]["added"], true);
        assert_eq!(inbox["rows"][1]["added"], false);
        assert_eq!(inbox["view"]["content"], "complete");

        let not_requested = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox/123/preview",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(not_requested.status(), StatusCode::NOT_FOUND);

        let requested = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/inbox/123/preview",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(requested.status(), StatusCode::ACCEPTED);
        let requested = response_json(requested).await;
        assert_eq!(requested["view"]["load"], "loading");
        assert_eq!(requested["conversation"]["data"], Value::Null);
        let request_id = requested["request_id"].as_u64().unwrap();
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::FetchNotifDetailScoped { thread_id, request_id: id, repo, number: 7, kind }
                if thread_id == "123" && id == request_id && repo == "o/r" && kind == "PullRequest"
        ));

        let mut events = fixture.state.events.tx.subscribe();
        process_worker_message(
            &fixture.state,
            Msg::NotifDetailScoped {
                profile: "local".into(),
                thread_id: "123".into(),
                request_id,
                data: NotificationPreviewData::Ready {
                    convo: Ok(crate::state::plain_convo_entries(&[json!({
                        "author": "reviewer", "time": "2026-01-01T00:00:00Z", "text": "Looks good"
                    })])),
                    files_json: Ok(json!([{"path": "a.txt", "adds": 1, "dels": 0}]).to_string()),
                    diff: Ok(crate::state::parse_diff(
                        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -0,0 +1 @@\n+new\n",
                    )
                    .into_iter()
                    .map(crate::state::notification_diff_file)
                    .collect()),
                },
            },
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "notification_preview_changed");
        assert_eq!(event.thread_id.as_deref(), Some("123"));
        assert_eq!(event.request_id, Some(request_id));
        assert_eq!(event.profile.as_deref(), Some("local"));
        let preview = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox/123/preview",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(preview.status(), StatusCode::OK);
        let preview = response_json(preview).await;
        assert_eq!(preview["added"], true);
        assert_eq!(preview["view"]["content"], "complete");
        assert_eq!(
            preview["conversation"]["data"][0]["timestamp"],
            "2026-01-01T00:00:00Z"
        );
        assert_eq!(preview["files"]["data"][0]["path"], "a.txt");
        assert!(!preview["diff"]["data"].as_array().unwrap().is_empty());
        process_worker_message(
            &fixture.state,
            Msg::NotifDetailScoped {
                profile: "local".into(),
                thread_id: "123".into(),
                request_id: request_id.wrapping_sub(1),
                data: NotificationPreviewData::Failed {
                    error: ViewError::new("stale", "stale response"),
                },
            },
        );
        assert!(events.try_recv().is_err());

        let failed_request = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/inbox/124/preview",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(failed_request.status(), StatusCode::ACCEPTED);
        let failed_request = response_json(failed_request).await;
        let failed_request_id = failed_request["request_id"].as_u64().unwrap();
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::FetchNotifDetailScoped { thread_id, request_id: id, repo, number: 8, kind }
                if thread_id == "124" && id == failed_request_id && repo == "o/r" && kind == "Issue"
        ));
        process_worker_message(
            &fixture.state,
            Msg::NotifDetailScoped {
                profile: "local".into(),
                thread_id: "124".into(),
                request_id: failed_request_id,
                data: NotificationPreviewData::Failed {
                    error: ViewError::new("offline", "offline"),
                },
            },
        );
        let failed = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox/124/preview",
                Value::Null,
            ))
            .await
            .unwrap();
        let failed = response_json(failed).await;
        assert_eq!(failed["view"]["load"], "error");
        assert_eq!(failed["view"]["error"]["message"], "offline");
        assert_eq!(failed["added"], false);
    }

    #[tokio::test]
    async fn avatar_api_rejects_arbitrary_identities() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        for uri in ["/api/v1/avatars/bad!name", "/api/v1/avatars/team/octocat"] {
            let response = app
                .clone()
                .oneshot(authenticated(&fixture, Method::GET, uri, Value::Null))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn large_diff_page_numbers_only_the_selected_file() {
        let mut diff = String::new();
        for file in 0..40 {
            diff.push_str(&format!(
                "diff --git a/file-{file} b/file-{file}\n--- a/file-{file}\n+++ b/file-{file}\n@@ -1,2000 +1,2000 @@\n"
            ));
            for line in 0..2000 {
                diff.push_str(&format!("+file-{file}-line-{line}\n"));
            }
        }
        let page = diff_page(&diff, "head-large".into(), 39, 1504, 25).unwrap();
        assert_eq!(page["path"], "file-39");
        assert_eq!(page["head_sha"], "head-large");
        assert_eq!(page["total"], 2004);
        assert_eq!(page["offset"], 1504);
        assert_eq!(page["limit"], 25);
        assert_eq!(page["lines"].as_array().unwrap().len(), 25);
        assert_eq!(page["lines"][0]["kind"], "add");
        assert_eq!(page["lines"][0]["text"], "+file-39-line-1500");
        assert_eq!(page["lines"][0]["number"], 1501);
        assert_eq!(page["lines"][24]["text"], "+file-39-line-1524");
    }

    #[tokio::test]
    async fn mutations_update_real_db_outbox_and_emit_invalidation() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        insert_pr(&fixture, 2);
        let mut events = fixture.state.events.tx.subscribe();
        let app = router(fixture.state.clone(), None);
        let changed = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs/o/r/1",
                json!({"pinned": true, "on_board": true, "priority": 3, "status": "reviewed"}),
            ))
            .await
            .unwrap();
        assert_eq!(
            changed.status(),
            StatusCode::OK,
            "{:?}",
            response_json(changed).await
        );
        {
            let app = fixture.state.app.lock_recover();
            let row = app.db.get_pr_full("o/r", 1).unwrap().unwrap();
            assert_eq!(row["pinned"], 1);
            assert_eq!(row["on_board"], 1);
            assert_eq!(row["priority"], 3);
            assert_eq!(row["status"], "reviewed");
            assert_eq!(app.db.outbox_drain_scoped("", 0).unwrap().len(), 4);
        }
        let first = events.try_recv().unwrap();
        assert_eq!(first.kind, "pr_changed");
        assert_eq!(first.repo.as_deref(), Some("o/r"));
        assert!(events.try_recv().is_err());
        let rows = fixture.state.app.lock_recover().rows.clone();
        process_worker_message(&fixture.state, Msg::Rows(rows));
        let second = events.try_recv().unwrap();
        assert_eq!(second.kind, "rows_changed");
        assert!(second.seq > first.seq);

        let batch = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs",
                json!({
                    "keys": [{"repo": "o/r", "number": 1}, {"repo": "o/r", "number": 2}],
                    "changes": {"status": "rejected"}
                }),
            ))
            .await
            .unwrap();
        assert_eq!(batch.status(), StatusCode::OK);
        let app_state = fixture.state.app.lock_recover();
        assert_eq!(
            app_state.db.get_pr_full("o/r", 2).unwrap().unwrap()["status"],
            "rejected"
        );
        assert_eq!(app_state.db.outbox_drain_scoped("", 0).unwrap().len(), 6);
        drop(app_state);

        let missing = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs/o/r/999",
                json!({"pinned": true}),
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            fixture
                .state
                .app
                .lock_recover()
                .db
                .outbox_drain_scoped("", 0)
                .unwrap()
                .len(),
            6
        );
        let invalid = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs/o/r/1",
                json!({"status": "merged"}),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let invalid_priority = app
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs/o/r/1",
                json!({"priority": 4}),
            ))
            .await
            .unwrap();
        assert_eq!(invalid_priority.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn operation_commands_are_deduplicated_and_import_is_validated() {
        let mut fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        let accepted = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/sync",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(accepted.status(), StatusCode::ACCEPTED);
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::Scoped { command, .. } if matches!(*command, Cmd::Sync)
        ));
        let conflict = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/sync",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let invalid = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/import",
                json!({"url": "https://example.com/o/r/pull/4"}),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let imported = app
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/import",
                json!({"url": "https://github.com/o/r/pull/4/files"}),
            ))
            .await
            .unwrap();
        assert_eq!(imported.status(), StatusCode::ACCEPTED);
        match fixture.cmd_rx.try_recv().unwrap() {
            Cmd::Scoped { scope, command } => {
                assert_eq!(scope, pr_desk_rs::workbench::MutationScope::new("local", 1));
                match *command {
                    Cmd::AddNotifReview {
                        repo, number, url, ..
                    } => {
                        assert_eq!(repo, "o/r");
                        assert_eq!(number, 4);
                        assert_eq!(url, "https://github.com/o/r/pull/4");
                    }
                    _ => panic!("unexpected scoped command"),
                }
            }
            _ => panic!("unexpected command"),
        }
    }

    #[tokio::test]
    async fn stale_scope_between_read_and_write_cannot_leave_flags_or_inbox_changed() {
        let mut fixture = test_fixture();
        let scope = mutation_scope_from_headers(&fixture.state, &HeaderMap::new()).unwrap();
        assert_eq!(scope.generation, 1);
        fixture.state.app.lock_recover().profile_generation = 2;
        for operation in [Operation::Refresh, Operation::Sync, Operation::Assigned] {
            let error =
                begin_operation(&fixture.state, operation, Some(scope.clone())).unwrap_err();
            assert_eq!(error.status, StatusCode::CONFLICT);
            assert_eq!(error.code, "generation_mismatch");
            let app = fixture.state.app.lock_recover();
            assert!(!app.gh_refreshing);
            assert!(!app.sync_inflight);
            assert!(!app.assigned_sync_inflight);
        }
        assert!(fixture.cmd_rx.try_recv().is_err());

        let scope = mutation_scope_from_headers(&fixture.state, &HeaderMap::new()).unwrap();
        {
            let mut app = fixture.state.app.lock_recover();
            app.inbox_all = false;
            app.inbox_page = 4;
            app.inbox_has_more = true;
            app.profile_generation = 3;
        }
        let error = refresh_inbox_with_scope(
            &fixture.state,
            scope,
            InboxRefresh {
                all: Some(true),
                more: None,
            },
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.code, "generation_mismatch");
        let app = fixture.state.app.lock_recover();
        assert!(!app.inbox_all);
        assert_eq!(app.inbox_page, 4);
        assert!(app.inbox_has_more);
        assert!(fixture.cmd_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn headless_messages_update_inbox_and_review_without_desktop_selection() {
        let fixture = test_fixture();
        insert_pr(&fixture, 7);
        let mut events = fixture.state.events.tx.subscribe();
        let rows = vec![json!({
            "id": "123", "repo": "o/r", "title": "notice", "kind": "PullRequest",
            "url": "https://github.com/o/r/pull/7", "state": "open"
        })];
        process_worker_message(&fixture.state, Msg::InboxRows(rows.clone()));
        {
            let app = fixture.state.app.lock_recover();
            assert_eq!(app.selected, None);
            assert_eq!(app.inbox, rows);
            assert_eq!(app.inbox_view, rows);
        }
        assert_eq!(events.recv().await.unwrap().kind, "inbox_changed");

        process_worker_message(
            &fixture.state,
            Msg::ReviewProgress {
                repo: "o/r".into(),
                number: 7,
                text: "halfway".into(),
            },
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "review_progress");
        assert_eq!(event.head_sha.as_deref(), Some("head-1"));
        let snapshot = worker::assemble_detail(&fixture.state.app, "o/r", 7)
            .unwrap()
            .unwrap();
        let detail = serde_json::to_value(detail_view(&fixture.state, snapshot)).unwrap();
        assert_eq!(detail["review_status"], "running");
        assert_eq!(detail["review_progress"], "halfway");

        process_worker_message(&fixture.state, Msg::ClosePanel);
        assert_eq!(events.recv().await.unwrap().kind, "profile_changed");
    }

    #[tokio::test]
    async fn structured_review_settlement_carries_identity_and_updates_detail() {
        let fixture = test_fixture();
        insert_pr(&fixture, 7);
        let mut events = fixture.state.events.tx.subscribe();
        process_worker_message(
            &fixture.state,
            Msg::ReviewSettled(crate::state::ReviewSettlement {
                profile: "local".into(),
                generation: 3,
                repo: "o/r".into(),
                number: 7,
                head_sha: Some("head-1".into()),
                success: false,
                code: "llm_not_configured",
                error: Some("missing LLM".into()),
            }),
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "review_settled");
        assert_eq!(event.code.as_deref(), Some("llm_not_configured"));
        assert_eq!(event.profile.as_deref(), Some("local"));
        assert_eq!(event.generation, Some(3));
        assert_eq!(event.head_sha.as_deref(), Some("head-1"));
        let snapshot = worker::assemble_detail(&fixture.state.app, "o/r", 7)
            .unwrap()
            .unwrap();
        let detail = serde_json::to_value(detail_view(&fixture.state, snapshot)).unwrap();
        assert_eq!(detail["review_status"], "failed");
        assert_eq!(detail["review_progress"], "missing LLM");
    }

    #[tokio::test]
    async fn bounded_event_stream_reports_lag_and_recovers_with_newer_events() {
        let hub = EventHub::new(2);
        let mut receiver = hub.tx.subscribe();
        hub.simple("rows_changed");
        hub.simple("inbox_changed");
        hub.simple("bootstrap_changed");
        assert!(matches!(
            receiver.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));
        let resync_seq = hub.current_sequence();
        assert_eq!(resync_seq, 3);
        assert_eq!(receiver.recv().await.unwrap().seq, 2);
        assert_eq!(receiver.recv().await.unwrap().seq, 3);
        hub.simple("rows_changed");
        let newer = receiver.recv().await.unwrap();
        assert!(newer.seq > resync_seq);
        assert_eq!(newer.kind, "rows_changed");
    }

    #[test]
    fn concurrent_event_emitters_preserve_gapless_broadcast_sequence() {
        const THREADS: usize = 8;
        const EVENTS_PER_THREAD: usize = 100;
        const TOTAL: usize = THREADS * EVENTS_PER_THREAD;
        let hub = EventHub::new(TOTAL);
        let mut receiver = hub.tx.subscribe();
        let barrier = Arc::new(std::sync::Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let hub = hub.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..EVENTS_PER_THREAD {
                        hub.simple("operation_status");
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        for expected in 1..=TOTAL as u64 {
            let event = receiver.try_recv().unwrap();
            assert_eq!(event.seq, expected);
        }
        assert_eq!(hub.current_sequence(), TOTAL as u64);
        assert!(receiver.try_recv().is_err());
    }

    fn inert_kimi_session(exited: bool) -> Arc<KimiSession> {
        let (commands, receiver) = std_mpsc::sync_channel(1);
        drop(receiver);
        let hub = Arc::new(Mutex::new(SessionHub::new()));
        if exited {
            hub.lock_recover().exit(None);
        }
        Arc::new(KimiSession {
            commands,
            hub,
            thread: Mutex::new(None),
        })
    }

    fn test_kimi_key(number: i64) -> KimiKey {
        KimiKey::new(
            "local".into(),
            "o/r".into(),
            number,
            0,
            &std::env::temp_dir(),
        )
    }

    fn tracked_kimi_session() -> Arc<KimiSession> {
        let (commands, receiver) = std_mpsc::sync_channel(1);
        let hub = Arc::new(Mutex::new(SessionHub::new()));
        let thread_hub = hub.clone();
        let thread = std::thread::spawn(move || {
            while let Ok(command) = receiver.recv() {
                if matches!(command, PtyCommand::Close) {
                    thread_hub.lock_recover().exit(None);
                    break;
                }
            }
        });
        Arc::new(KimiSession {
            commands,
            hub,
            thread: Mutex::new(Some(thread)),
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn duplicate_kimi_creation_is_serialized_to_one_session() {
        let registry = Arc::new(KimiRegistry::default());
        let key = test_kimi_key(99);
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let registry = registry.clone();
            let key = key.clone();
            let starts = starts.clone();
            let barrier = barrier.clone();
            tasks.spawn(async move {
                barrier.wait().await;
                registry
                    .session_with_factory(key, false, async move {
                        starts.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Ok(tracked_kimi_session())
                    })
                    .await
                    .unwrap()
            });
        }
        barrier.wait().await;
        let first = tasks.join_next().await.unwrap().unwrap();
        let second = tasks.join_next().await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(registry.sessions.lock_recover().len(), 1);
        registry.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_kimi_creation_never_exceeds_capacity() {
        let registry = Arc::new(KimiRegistry::default());
        let mut tasks = tokio::task::JoinSet::new();
        for number in 0..(MAX_KIMI_SESSIONS + 4) as i64 {
            let registry = registry.clone();
            tasks.spawn(async move {
                registry
                    .session_with_factory(test_kimi_key(number), false, async {
                        tokio::task::yield_now().await;
                        Ok(inert_kimi_session(false))
                    })
                    .await
            });
        }
        let mut accepted = 0;
        let mut rejected = 0;
        while let Some(result) = tasks.join_next().await {
            match result.unwrap() {
                Ok(_) => accepted += 1,
                Err(_) => rejected += 1,
            }
        }
        assert_eq!(accepted, MAX_KIMI_SESSIONS);
        assert_eq!(rejected, 4);
        assert_eq!(registry.sessions.lock_recover().len(), MAX_KIMI_SESSIONS);
        registry.shutdown();
    }

    #[tokio::test]
    async fn fresh_kimi_replacement_closes_the_previous_session() {
        let registry = KimiRegistry::default();
        let key = test_kimi_key(100);
        let original = registry
            .session_with_factory(key.clone(), false, async { Ok(tracked_kimi_session()) })
            .await
            .unwrap();
        let replacement = registry
            .session_with_factory(key.clone(), true, async { Ok(tracked_kimi_session()) })
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&original, &replacement));
        assert!(original.is_exited());
        assert!(Arc::ptr_eq(
            &registry.lookup_live(&key).unwrap(),
            &replacement
        ));
        registry.shutdown();
        assert!(replacement.is_exited());
    }

    #[test]
    fn close_is_delivered_after_a_full_input_queue_drains() {
        let (commands, receiver) = std_mpsc::sync_channel(128);
        for expected in 0_u8..128 {
            commands
                .try_send(PtyCommand::Input(vec![expected]))
                .unwrap();
        }
        let session = Arc::new(KimiSession {
            commands,
            hub: Arc::new(Mutex::new(SessionHub::new())),
            thread: Mutex::new(Some(std::thread::spawn(|| {}))),
        });
        let (done_tx, done_rx) = std_mpsc::channel();
        let closer = {
            let session = session.clone();
            std::thread::spawn(move || {
                session.close();
                done_tx.send(()).unwrap();
            })
        };
        assert_eq!(
            done_rx.recv_timeout(Duration::from_millis(100)),
            Err(std_mpsc::RecvTimeoutError::Timeout),
            "close must wait for capacity instead of discarding the close command"
        );
        for expected in 0_u8..128 {
            match receiver.recv_timeout(Duration::from_secs(1)).unwrap() {
                PtyCommand::Input(bytes) => assert_eq!(bytes, vec![expected]),
                _ => panic!("queued input was reordered"),
            }
        }
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(1)),
            Ok(PtyCommand::Close)
        ));
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        closer.join().unwrap();

        let (commands, receiver) = std_mpsc::sync_channel(1);
        drop(receiver);
        let disconnected = KimiSession {
            commands,
            hub: Arc::new(Mutex::new(SessionHub::new())),
            thread: Mutex::new(None),
        };
        disconnected.close();
    }

    #[test]
    fn registry_reuses_only_live_sessions_and_prunes_exited_sessions() {
        let registry = KimiRegistry::default();
        let key = test_kimi_key(0);
        registry
            .sessions
            .lock_recover()
            .insert(key.clone(), inert_kimi_session(true));
        assert!(registry.lookup_live(&key).is_none());
        assert!(registry.has_capacity(&key));
        assert!(!registry.sessions.lock_recover().contains_key(&key));

        let live = inert_kimi_session(false);
        registry
            .sessions
            .lock_recover()
            .insert(key.clone(), live.clone());
        let reused = registry.lookup_live(&key).unwrap();
        assert!(Arc::ptr_eq(&reused, &live));
        for number in 1..MAX_KIMI_SESSIONS as i64 {
            registry
                .sessions
                .lock_recover()
                .insert(test_kimi_key(number), inert_kimi_session(false));
        }
        let additional = test_kimi_key(MAX_KIMI_SESSIONS as i64);
        assert!(!registry.has_capacity(&additional));

        live.hub.lock_recover().exit(None);
        assert!(registry.lookup_live(&key).is_none());
        assert!(registry.has_capacity(&additional));
    }

    #[test]
    fn replayed_exit_status_is_sent_then_closes_the_connection() {
        let session = inert_kimi_session(true);
        let (_, _, status) = session.attach();
        assert!(matches!(status.as_slice(), [PtyEvent::Exit(None)]));
        assert!(!continue_after_replay_event(true, &status[0]));
        assert!(continue_after_replay_event(true, &PtyEvent::Ready));
        assert!(!continue_after_replay_event(false, &PtyEvent::Ready));
    }

    #[test]
    fn terminal_helpers_bound_replay_dimensions_and_launch_mode() {
        let mut replay = ReplayBuffer::default();
        replay.push(vec![b'a'; 600 * 1024]);
        replay.push(vec![b'b'; 600 * 1024]);
        assert_eq!(replay.bytes, KIMI_REPLAY_BYTES);
        let bytes = replay.snapshot().concat();
        assert_eq!(bytes.len(), KIMI_REPLAY_BYTES);
        assert!(
            bytes[..KIMI_REPLAY_BYTES - 600 * 1024]
                .iter()
                .all(|byte| *byte == b'a')
        );
        assert!(
            bytes[KIMI_REPLAY_BYTES - 600 * 1024..]
                .iter()
                .all(|byte| *byte == b'b')
        );
        replay.push(vec![b'c'; KIMI_REPLAY_BYTES + 10]);
        assert_eq!(replay.bytes, KIMI_REPLAY_BYTES);
        assert!(replay.snapshot().concat().iter().all(|byte| *byte == b'c'));

        assert!(valid_terminal_size(20, 2));
        assert!(valid_terminal_size(500, 200));
        assert!(!valid_terminal_size(19, 24));
        assert!(!valid_terminal_size(80, 1));
        assert!(!valid_terminal_size(501, 24));
        assert_eq!(
            kimi_terminal::kimi_launch_args(false),
            vec!["--yolo", "--continue"]
        );
        assert_eq!(kimi_terminal::kimi_launch_args(true), vec!["--yolo"]);
        assert_eq!(MAX_KIMI_INPUT, 16 * 1024);
        assert_eq!(MAX_KIMI_SESSIONS, 4);
    }

    fn embedded_json(server: &EmbeddedServer, path: &str) -> Value {
        use std::io::{Read, Write};

        let mut stream =
            std::net::TcpStream::connect_timeout(&server.address, Duration::from_secs(2)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let cookie = format!("{COOKIE_NAME}={}", server.state.cookie_value);
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
            server.address
        )
        .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        serde_json::from_str(response.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    }

    #[test]
    fn generated_web_tokens_contain_32_secure_random_bytes() {
        let first = generate_token().unwrap();
        let second = generate_token().unwrap();
        assert_eq!(hex::decode(&first).unwrap().len(), 32);
        assert_eq!(hex::decode(&second).unwrap().len(), 32);
        assert_ne!(first, second);
    }

    #[test]
    fn embedded_server_reuses_app_forwards_messages_and_stops_twice() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        for number in [41, 42] {
            app.lock_recover()
                .db
                .upsert_pr(&json!({
                    "repo": "o/r", "number": number, "title": format!("embedded-{number}"),
                    "author": "octocat", "head_sha": "head-1", "status": "pending",
                    "source": "inbox"
                }))
                .unwrap();
            let server = start_embedded_with_dist(
                app.clone(),
                cmd_tx.clone(),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                TEST_TOKEN.into(),
                false,
                None,
            )
            .unwrap();
            assert!(Arc::ptr_eq(&server.state.app, &app));
            assert!(server.is_running());
            assert!(server.error().is_none());
            assert!(cmd_rx.try_recv().is_err());
            let rows = embedded_json(&server, "/api/v1/prs");
            assert!(rows.as_array().unwrap().iter().any(|row| {
                row["number"].as_i64() == Some(number)
                    && row["title"].as_str() == Some(format!("embedded-{number}").as_str())
            }));

            let mut events = server.state.events.tx.subscribe();
            server.forward(Msg::InboxRows(vec![json!({
                "id": format!("thread-{number}"), "repo": "o/r", "kind": "PullRequest"
            })]));
            assert_eq!(events.try_recv().unwrap().kind, "inbox_changed");
            assert_eq!(
                app.lock_recover().inbox[0]["id"].as_str(),
                Some(format!("thread-{number}").as_str())
            );
            let kimi = server.state.kimi.clone();
            kimi.sessions
                .lock_recover()
                .insert(test_kimi_key(number), inert_kimi_session(false));
            server.stop().unwrap();
            assert!(kimi.sessions.lock_recover().is_empty());
            assert!(cmd_rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn real_pty_session_supports_input_output_resize_replay_and_close() {
        #[cfg(windows)]
        let (shell, args) = ("cmd", vec!["/Q".into()]);
        #[cfg(not(windows))]
        let (shell, args) = ("sh", vec!["-i".into()]);
        let session = KimiSession::start(PtyConfig {
            shell: Some(shell.into()),
            args,
            cwd: None,
            env: Vec::new(),
            initial_size: TerminalSize::new(100, 32),
        })
        .unwrap();
        let (mut events, _, initial_status) = session.attach();
        let mut received_ready = initial_status
            .iter()
            .any(|event| matches!(event, PtyEvent::Ready));
        session.resize(TerminalSize::new(80, 24)).unwrap();
        session
            .input(b"echo PR_DESK_WEB_PTY_OK\r".to_vec())
            .unwrap();
        let mut output = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline
            && !String::from_utf8_lossy(&output).contains("PR_DESK_WEB_PTY_OK")
        {
            match tokio::time::timeout(Duration::from_millis(250), events.recv()).await {
                Ok(Ok(PtyEvent::Output(bytes))) => output.extend(bytes),
                Ok(Ok(PtyEvent::Ready)) => received_ready = true,
                Ok(Ok(_)) => {}
                Ok(Err(error)) => panic!("PTY receive failed: {error}"),
                Err(_) => panic!("timed out waiting for PTY output"),
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("PR_DESK_WEB_PTY_OK"));
        assert!(
            received_ready,
            "plain shell must become ready without Kimi CLI welcome or MCP output"
        );
        session.close();
        assert!(session.is_exited());
        let (_, replay, status) = session.attach();
        assert!(String::from_utf8_lossy(&replay.concat()).contains("PR_DESK_WEB_PTY_OK"));
        assert!(
            status.iter().any(|event| matches!(event, PtyEvent::Ready)),
            "replay attach must restore the transport-ready state"
        );
        assert!(
            status
                .iter()
                .any(|event| matches!(event, PtyEvent::Exit(_)))
        );
    }

    #[test]
    fn scoped_review_prepare_rejects_profile_switch_without_writing_new_db() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        let expected = mutation_scope_from_headers(&fixture.state, &HeaderMap::new()).unwrap();
        let replacement = Db::open_memory().unwrap();
        replacement
            .upsert_pr(&json!({
                "repo": "o/r", "number": 1, "title": "same PR in another profile",
                "author": "octocat", "head_sha": "head-1", "status": "pending"
            }))
            .unwrap();
        {
            let mut app = fixture.state.app.lock_recover();
            app.db = replacement;
            app.cfg.active_profile = "other".into();
            app.profile_generation += 1;
        }
        let request = pr_desk_rs::review::store::ReviewInteraction {
            repo: "o/r".into(),
            number: 1,
            client_id: "race-client".into(),
            text: "must not cross profiles".into(),
            anchor: pr_desk_rs::review::store::ReviewAnchor::default(),
            retry: false,
        };
        let error =
            worker::prepare_review_interaction_scoped(&fixture.state.app, &request, &expected)
                .unwrap_err();
        assert!(error.downcast_ref::<MutationScopeMismatch>().is_some());
        assert!(
            pr_desk_rs::review::store::load_messages(
                &fixture.state.app.lock_recover().db,
                "o/r",
                1,
            )
            .unwrap()
            .is_empty()
        );
    }

    #[tokio::test]
    async fn review_interaction_api_enforces_idempotency_retry_and_scope() {
        let mut fixture = test_fixture();
        insert_pr(&fixture, 1);
        let app = router(fixture.state.clone(), None);
        let path = "/api/v1/prs/o/r/1/review/interactions";
        let body = json!({"client_id": "web-1", "text": "focus on correctness"});
        let first = app
            .clone()
            .oneshot(authenticated(&fixture, Method::POST, path, body.clone()))
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(response_json(first).await["accepted"], true);
        assert_review_interaction_command(fixture.cmd_rx.recv().await.unwrap());

        let duplicate = app
            .clone()
            .oneshot(authenticated(&fixture, Method::POST, path, body.clone()))
            .await
            .unwrap();
        let duplicate_body = response_json(duplicate).await;
        assert_eq!(duplicate_body["accepted"], false);
        assert_eq!(duplicate_body["idempotent"], true);
        assert!(fixture.cmd_rx.try_recv().is_err());

        let conflict = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                path,
                json!({"client_id": "web-1", "text": "different"}),
            ))
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert!(fixture.cmd_rx.try_recv().is_err());

        let message = pr_desk_rs::review::store::load_messages(
            &fixture.state.app.lock_recover().db,
            "o/r",
            1,
        )
        .unwrap()
        .remove(0);
        pr_desk_rs::review::store::fail_interaction(
            &fixture.state.app.lock_recover().db,
            message.id,
            "mock failure",
        )
        .unwrap();
        let retry = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                path,
                json!({"client_id": "web-1", "text": "focus on correctness", "retry": true}),
            ))
            .await
            .unwrap();
        assert_eq!(response_json(retry).await["accepted"], true);
        assert_review_interaction_command(fixture.cmd_rx.recv().await.unwrap());

        let stale = app
            .clone()
            .oneshot(authenticated_for_profile(
                &fixture,
                Method::POST,
                path,
                json!({"client_id": "wrong-profile", "text": "must not persist"}),
                "other",
            ))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let messages = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/1/review/messages",
                Value::Null,
            ))
            .await
            .unwrap();
        let messages = response_json(messages).await;
        assert_eq!(messages.as_array().unwrap().len(), 1);
        assert!(messages[0]["draft"]["request"]["text"].is_string());
    }

    #[tokio::test]
    async fn review_run_detail_and_events_share_run_identity() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        let run = pr_desk_rs::review::store::create_run(
            &fixture.state.app.lock_recover().db,
            "o/r",
            1,
            "head-1",
            "instructions",
        )
        .unwrap();
        let request = pr_desk_rs::review::store::ReviewInteraction {
            repo: "o/r".into(),
            number: 1,
            client_id: "detail-client".into(),
            text: "question".into(),
            anchor: pr_desk_rs::review::store::ReviewAnchor::default(),
            retry: false,
        };
        let message = pr_desk_rs::review::store::begin_interaction(
            &fixture.state.app.lock_recover().db,
            &request,
            "head-1",
        )
        .unwrap()
        .message;
        let failed_run =
            {
                let app = fixture.state.app.lock_recover();
                let fixture_json: Value = serde_json::from_str(include_str!(
                    "../webui/src/test/fixtures/workbench-detail.json"
                ))
                .unwrap();
                let mut report = fixture_json["review"]["report"].clone();
                report["repo"] = json!("o/r");
                report["number"] = json!(1);
                report["head_sha"] = json!("head-1");
                app.db.conn.execute(
                "UPDATE review_runs SET status='complete', phase='complete', report_json=?2,
                    started_at='2026-01-01T00:00:01Z' WHERE id=?1",
                rusqlite::params![run.id, report.to_string()],
            ).unwrap();
                app.db.conn.execute(
                "UPDATE review_messages SET status='complete', response_json=?2 WHERE id=?1",
                rusqlite::params![
                    message.id,
                    json!({"turn_id": "turn-1", "status": "partial", "answer": "answer"})
                        .to_string()
                ],
            ).unwrap();
                let failed =
                    pr_desk_rs::review::store::create_run(&app.db, "o/r", 1, "head-1", "retry")
                        .unwrap();
                pr_desk_rs::review::store::fail_run(&app.db, &failed.id, "model failed").unwrap();
                app.db
                    .conn
                    .execute(
                        "UPDATE review_runs SET started_at='2026-01-02T00:00:01Z' WHERE id=?1",
                        rusqlite::params![failed.id],
                    )
                    .unwrap();
                failed
            };
        let app = router(fixture.state.clone(), None);
        let run_response = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/1/review/run",
                Value::Null,
            ))
            .await
            .unwrap();
        let bundle = response_json(run_response).await;
        assert_eq!(bundle["run"]["id"].as_str(), Some(failed_run.id.as_str()));
        assert_eq!(bundle["run"]["status"], "failed");
        assert_eq!(bundle["report_run_id"].as_str(), Some(run.id.as_str()));
        assert!(bundle["report"].is_object());
        assert_eq!(bundle["messages"][0]["client_id"], "detail-client");
        assert_eq!(bundle["messages"][0]["response"]["status"], "partial");
        let detail = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/1",
                Value::Null,
            ))
            .await
            .unwrap();
        let detail = response_json(detail).await;
        assert_eq!(
            detail["review"]["run"]["id"].as_str(),
            Some(failed_run.id.as_str())
        );
        assert_eq!(
            detail["review"]["report_run_id"].as_str(),
            Some(run.id.as_str())
        );
        assert!(detail["review"]["report"].is_object());
        assert_eq!(detail["review_started_at"], "2026-01-02T00:00:01Z");
        assert_eq!(
            detail["review"]["discussion"][0]["client_id"],
            "detail-client"
        );
        let generation = fixture.state.app.lock_recover().profile_generation;
        process_worker_message(
            &fixture.state,
            Msg::ReviewRunProgress(crate::state::ReviewRunEvent {
                profile: "local".into(),
                generation,
                run_id: "run-old".into(),
                repo: "o/r".into(),
                number: 1,
                head_sha: "head-old".into(),
                status: "failed".into(),
                phase: "failed".into(),
                agent_id: None,
                text: "late old failure".into(),
            }),
        );
        let stale_detail = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/prs/o/r/1",
                Value::Null,
            ))
            .await
            .unwrap();
        let stale_detail = response_json(stale_detail).await;
        assert_ne!(stale_detail["review_progress"], "late old failure");

        let mut events = fixture.state.events.tx.subscribe();
        process_worker_message(
            &fixture.state,
            Msg::ReviewRunFinished(crate::state::ReviewRunEvent {
                profile: "local".into(),
                generation,
                run_id: run.id.clone(),
                repo: "o/r".into(),
                number: 1,
                head_sha: "head-1".into(),
                status: "partial".into(),
                phase: "complete".into(),
                agent_id: Some("r1-agent-1".into()),
                text: "partial result".into(),
            }),
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "review_run_finished");
        assert_eq!(event.run_id.as_deref(), Some(run.id.as_str()));
        assert_eq!(event.head_sha.as_deref(), Some("head-1"));
        assert_eq!(event.phase.as_deref(), Some("complete"));
        assert_eq!(event.agent_id.as_deref(), Some("r1-agent-1"));
    }
}
