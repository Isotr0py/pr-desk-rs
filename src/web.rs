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
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use egui_xterm_pty::{PtyBackend, PtyConfig, TerminalInput, TerminalSize};
use pr_desk_rs::config::{Config, normalize_poll_interval_min};
use pr_desk_rs::db::Db;
use pr_desk_rs::{diffview, github};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc::UnboundedSender, watch};
use tower_http::services::{ServeDir, ServeFile};

use crate::kimi_terminal::{self, KimiKey};
use crate::state::{
    App, Cmd, ImportanceProps, LockRecover, Msg, NeedsYouRow, PART_CHECKS, PART_CONVO, PART_FILES,
    PanelData, ReviewProps, agent_decision_row, list_sources,
};
use crate::worker;

const COOKIE_NAME: &str = "pr_desk_session";
const PROTOCOL_VERSION: u32 = 1;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_BATCH_KEYS: usize = 100;
const MAX_DIFF_LIMIT: usize = 1000;
const MAX_NOTIF_DETAIL_CACHE: usize = 32;
const EVENT_CHANNEL_CAPACITY: usize = 256;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_FAILURES: usize = 5;
const MAX_KIMI_SESSIONS: usize = 4;
const MAX_KIMI_INPUT: usize = 16 * 1024;
const KIMI_REPLAY_BYTES: usize = 1024 * 1024;
const LOCAL_SYNC_GENERATION: i64 = 0;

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
    log: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_count: Option<usize>,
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
        self.emit_with_log(kind, repo, number, head_sha, text, status, None);
    }

    fn emit_with_log(
        &self,
        kind: impl Into<String>,
        repo: Option<String>,
        number: Option<i64>,
        head_sha: Option<String>,
        text: Option<String>,
        status: Option<String>,
        log: Option<Vec<String>>,
    ) {
        let _guard = self.emit_lock.lock_recover();
        let event = WebEvent {
            seq: self.sequence.fetch_add(1, Ordering::SeqCst) + 1,
            kind: kind.into(),
            repo,
            number,
            head_sha,
            text,
            status,
            log,
            thread_id: None,
            open_count: None,
        };
        let _ = self.tx.send(event);
    }

    fn simple(&self, kind: &str) {
        self.emit(kind, None, None, None, None, None);
    }

    fn pr(&self, kind: &str, repo: String, number: i64, head_sha: Option<String>) {
        self.emit(kind, Some(repo), Some(number), head_sha, None, None);
    }

    fn notification(&self, thread_id: String, repo: String, number: i64, status: &str) {
        let _guard = self.emit_lock.lock_recover();
        let event = WebEvent {
            seq: self.sequence.fetch_add(1, Ordering::SeqCst) + 1,
            kind: "notif_detail_changed".into(),
            repo: Some(repo),
            number: Some(number),
            head_sha: None,
            text: None,
            status: Some(status.into()),
            log: None,
            thread_id: Some(thread_id),
            open_count: None,
        };
        let _ = self.tx.send(event);
    }

    fn refresh_done(&self, open_count: usize) {
        let _guard = self.emit_lock.lock_recover();
        let event = WebEvent {
            seq: self.sequence.fetch_add(1, Ordering::SeqCst) + 1,
            kind: "operation_status".into(),
            repo: None,
            number: None,
            head_sha: None,
            text: None,
            status: Some("refresh_done".into()),
            log: None,
            thread_id: None,
            open_count: Some(open_count),
        };
        let _ = self.tx.send(event);
    }

    fn current_sequence(&self) -> u64 {
        self.sequence.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
struct ReviewView {
    status: String,
    progress: String,
    log: Vec<String>,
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
    notif_details: Arc<Mutex<HashMap<String, Value>>>,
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
            notif_details: Arc::new(Mutex::new(HashMap::new())),
            kimi: Arc::new(KimiRegistry::default()),
            kimi_enabled,
            shutdown_tx,
        }
    }

    fn review_key(&self, repo: &str, number: i64) -> (String, String, i64) {
        (
            self.app.lock_recover().cfg.active_profile.clone(),
            repo.to_string(),
            number,
        )
    }
}

fn process_worker_message(state: &WebState, msg: Msg) {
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
        Msg::InboxRows(rows) => {
            {
                let mut app = state.app.lock_recover();
                app.inbox = rows;
                app.inbox_view = crate::state::inbox_filtered(&app);
                app.inbox_loading_more = false;
            }
            state.events.simple("inbox_changed");
        }
        Msg::ReviewProgress {
            repo,
            number,
            text,
            log,
        } => {
            let key = state.review_key(&repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "running".into(),
                    progress: text.clone(),
                    log: log.clone(),
                },
            );
            state.events.emit_with_log(
                "review_progress",
                Some(repo.clone()),
                Some(number),
                current_head(&state.app, &repo, number),
                Some(text),
                Some("running".into()),
                Some(log),
            );
        }
        Msg::ReviewDone { repo, number } => {
            let key = state.review_key(&repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "done".into(),
                    progress: String::new(),
                    log: Vec::new(),
                },
            );
            let head_sha = current_head(&state.app, &repo, number);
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
            let key = state.review_key(&repo, number);
            state.reviews.lock_recover().insert(
                key,
                ReviewView {
                    status: "failed".into(),
                    progress: err.clone(),
                    log: Vec::new(),
                },
            );
            state.events.emit(
                "review_failed",
                Some(repo.clone()),
                Some(number),
                current_head(&state.app, &repo, number),
                Some(err),
                Some("failed".into()),
            );
        }
        Msg::Status(text) => state.events.emit(
            "operation_status",
            None,
            None,
            None,
            Some(text),
            Some("message".into()),
        ),
        Msg::RefreshDone(open_count) => {
            state.events.refresh_done(open_count);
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
        Msg::AgentReviewUpdated {
            profile,
            repo,
            number,
        } => {
            if state.app.lock_recover().cfg.active_profile == profile {
                let head_sha = current_head(&state.app, &repo, number);
                state.events.pr("pr_changed", repo, number, head_sha);
                state.events.simple("needs_you_changed");
            }
        }
        Msg::NeedsYouLoaded(rows) => {
            {
                let mut app = state.app.lock_recover();
                app.needs_you = rows;
                app.needs_you_loading = false;
            }
            state.events.simple("needs_you_changed");
        }
        Msg::ConvoAvatars { repo, number } => {
            let head_sha = current_head(&state.app, &repo, number);
            state
                .events
                .pr("pr_changed", repo.clone(), number, head_sha.clone());
            state.events.pr("avatars_changed", repo, number, head_sha);
        }
        Msg::NotifDetail {
            thread_id,
            repo,
            number,
            convo,
            files_json,
            diff_files,
        } => process_notif_detail(
            state, thread_id, repo, number, convo, files_json, diff_files,
        ),
        Msg::NotifDetailFailed {
            thread_id,
            repo,
            number,
            err,
        } => process_notif_detail_failed(state, thread_id, repo, number, err),
        Msg::Profiles { active, .. } => {
            state
                .reviews
                .lock_recover()
                .retain(|(profile, _, _), _| profile == &active);
            state.notif_details.lock_recover().clear();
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

fn cloned_db(app: &Arc<Mutex<App>>) -> Db {
    app.lock_recover()
        .db
        .as_ref()
        .expect("local web server requires a database")
        .clone()
}

fn current_head(app: &Arc<Mutex<App>>, repo: &str, number: i64) -> Option<String> {
    cloned_db(app)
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
    if !matches!(method, Method::GET | Method::HEAD) && !same_origin(&headers) {
        return Err(ApiError::forbidden("cross-origin mutation rejected"));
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
    let mut capabilities = vec![
        "prs",
        "pr_live",
        "reviews",
        "agent_review",
        "needs_you",
        "notifications",
        "profiles",
        "profile_copy",
        "local_delete",
        "avatars",
        "events",
    ];
    if state.kimi_enabled {
        capabilities.push("kimi");
    }
    let (mut response, db) = {
        let app = state.app.lock_recover();
        let last_sync = (*app.last_sync.lock_recover())
            .map(|value| value.format("%Y-%m-%dT%H:%M:%S%.3f").to_string());
        (
            json!({
                "protocol_version": PROTOCOL_VERSION,
                "capabilities": capabilities,
                "github_configured": app.cfg.token().is_some(),
                "profile_generation": app.profile_generation,
                "last_sync": last_sync,
                "language": app.cfg.language,
                "active_profile": app.cfg.active_profile,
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
            }),
            app.db
                .as_ref()
                .expect("local web server requires a database")
                .clone(),
        )
    };
    response["tombstone_count"] = json!(db.tombstone_count().unwrap_or(0));
    Json(response)
}

async fn list_prs(State(state): State<WebState>) -> ApiResult<Json<Vec<Value>>> {
    let (db, sources) = {
        let app = state.app.lock_recover();
        (
            app.db
                .as_ref()
                .expect("local web server requires a database")
                .clone(),
            list_sources(&app.cfg),
        )
    };
    let rows = db.list_prs(sources).map_err(ApiError::internal)?;
    Ok(Json(rows))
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

fn repo_name(owner: &str, repo: &str) -> ApiResult<String> {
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
    let exists = cloned_db(app)
        .pr_exists(repo, number)
        .map_err(ApiError::internal)?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found("pull request not found"))
    }
}

fn importance_json(props: &ImportanceProps) -> Value {
    json!({
        "score": props.score,
        "method": props.method,
        "version": props.version,
        "updated_at": props.updated_at,
        "factors": props.factors.iter().map(|factor| json!({
            "group": factor.group,
            "label": factor.label,
            "label_key": factor.label_key,
            "points": factor.points,
            "max_points": factor.max_points,
            "evidence": factor.evidence,
            "rule_evidence": factor.rule_evidence,
        })).collect::<Vec<_>>(),
    })
}

fn review_json(props: &ReviewProps) -> Value {
    json!({
        "has": props.has,
        "score": props.score,
        "dimensions": props.dimensions.iter().map(|(label, score)| json!({
            "label": label,
            "score": score,
        })).collect::<Vec<_>>(),
        "summary": props.summary,
        "size_line": props.size_line,
        "flagged": props.flagged,
        "reviewed_at": props.reviewed_at,
        "comments": props.comments.iter().map(|comment| json!({
            "severity": comment.severity,
            "category": comment.category,
            "location": comment.location,
            "content": comment.content,
        })).collect::<Vec<_>>(),
        "head_sha": props.head_sha,
        "scoring_version": props.scoring_version,
    })
}

fn agent_review_json(props: &crate::state::AgentReviewProps) -> Value {
    json!({
        "has": props.has,
        "status": props.status,
        "reviewed_head_sha": props.reviewed_head_sha,
        "verdict": props.verdict,
        "summary": props.summary,
        "validation": props.validation,
        "error": props.error,
        "stale": props.stale,
        "findings": props.findings.iter().map(|finding| json!({
            "id": finding.id,
            "severity": finding.severity,
            "location": finding.location,
            "title": finding.title,
            "evidence": finding.evidence,
            "suggestion": finding.suggestion,
            "status": finding.status,
            "human_status": finding.human_status,
            "resolution_note": finding.resolution_note,
        })).collect::<Vec<_>>(),
        "decisions": props.decisions.iter().map(|decision| json!({
            "id": decision.id,
            "run_id": decision.run_id,
            "kind": decision.kind,
            "title": decision.title,
            "context": decision.context,
            "options": decision.options.iter().map(|(id, label)| json!({
                "id": id,
                "label": label,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

fn detail_json(state: &WebState, snapshot: worker::DetailSnapshot) -> Value {
    let worker::DetailSnapshot { panel, row, diff } = snapshot;
    let PanelData {
        repo,
        number,
        title,
        author,
        state: pr_state,
        ci,
        updated,
        priority,
        pinned,
        on_board,
        convo,
        checks_json,
        files_json,
        importance,
        review,
        agent_review,
        mut review_status,
        mut review_progress,
        mut review_log,
        head_sha,
    } = panel;
    let review_key = state.review_key(&repo, number);
    let review_view = state.reviews.lock_recover().get(&review_key).cloned();
    if let Some(view) = review_view {
        review_status = view.status;
        review_progress = view.progress;
        review_log = view.log;
    }
    let checks = serde_json::from_str::<Value>(&checks_json)
        .ok()
        .filter(|value| value.is_array())
        .unwrap_or_else(|| json!([]));
    let files = serde_json::from_str::<Value>(&files_json)
        .ok()
        .filter(|value| value.is_array())
        .unwrap_or_else(|| json!([]));
    json!({
        "repo": repo,
        "number": number,
        "title": title,
        "author": author,
        "url": row["url"].as_str().unwrap_or(""),
        "state": pr_state,
        "ci": ci,
        "updated": updated,
        "updated_at": row["updated_at"].as_str().unwrap_or(""),
        "priority": priority,
        "pinned": pinned,
        "on_board": on_board,
        "convo": convo.iter().map(|entry| json!({
            "kind": entry.kind,
            "author": entry.author,
            "time": entry.time,
            "text": entry.text,
        })).collect::<Vec<_>>(),
        "checks": checks,
        "files": files,
        "importance": importance_json(&importance),
        "review": review_json(&review),
        "agent_review": agent_review_json(&agent_review),
        "review_status": review_status,
        "review_progress": review_progress,
        "review_log": review_log,
        "head_sha": head_sha,
        "has_diff": diff.is_some(),
    })
}

async fn pr_detail(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<Json<Value>> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let snapshot = worker::assemble_detail(&state.app, &repo, number)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("pull request not found"))?;
    let review_raw = cloned_db(&state.app)
        .get_review(&repo, number)
        .map_err(ApiError::internal)?;
    let mut detail = detail_json(&state, snapshot);
    detail["review_raw"] = review_raw.unwrap_or(Value::Null);
    Ok(Json(detail))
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
            let kind = match kind {
                diffview::LineKind::Add => "add",
                diffview::LineKind::Del => "del",
                diffview::LineKind::Hunk => "hunk",
                diffview::LineKind::Meta => "meta",
                diffview::LineKind::Ctx => "ctx",
            };
            json!({"kind": kind, "text": text, "number": number})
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
    let db = cloned_db(&state.app);
    let head_sha = db
        .pr_head_sha(&repo, number)
        .map_err(ApiError::internal)?
        .unwrap_or_default();
    let diff = db.get_diff(&repo, number).map_err(ApiError::internal)?;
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

fn send_command(state: &WebState, command: Cmd) -> ApiResult<()> {
    state
        .cmd_tx
        .send(command)
        .map_err(|_| ApiError::unavailable("background worker is not running"))
}

async fn refresh_pr(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    send_command(
        &state,
        Cmd::FetchPrMeta {
            repo: repo.clone(),
            number,
        },
    )?;
    send_command(
        &state,
        Cmd::FetchPrLive {
            repo: repo.clone(),
            number,
            parts: PART_CONVO | PART_FILES | PART_CHECKS,
        },
    )?;
    send_command(&state, Cmd::FetchDiff { repo, number })?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrChanges {
    pinned: Option<bool>,
    on_board: Option<bool>,
    priority: Option<i64>,
    status: Option<String>,
}

impl PrChanges {
    fn fields(&self) -> ApiResult<Vec<(&'static str, Value)>> {
        let mut fields = Vec::new();
        if let Some(value) = self.pinned {
            fields.push(("pinned", json!(i64::from(value))));
        }
        if let Some(value) = self.on_board {
            fields.push(("on_board", json!(i64::from(value))));
        }
        if let Some(value) = self.priority {
            if !(0..=3).contains(&value) {
                return Err(ApiError::bad_request("priority must be between 0 and 3"));
            }
            fields.push(("priority", json!(value)));
        }
        if let Some(value) = &self.status {
            if !matches!(value.as_str(), "pending" | "reviewed" | "rejected") {
                return Err(ApiError::bad_request("invalid workflow status"));
            }
            fields.push(("status", json!(value)));
        }
        if fields.is_empty() {
            return Err(ApiError::bad_request("no supported changes supplied"));
        }
        Ok(fields)
    }
}

fn apply_changes(state: &WebState, keys: &[(String, i64)], changes: &PrChanges) -> ApiResult<()> {
    let fields = changes.fields()?;
    let (db, endpoint) = {
        let app = state.app.lock_recover();
        let endpoint = app
            .cfg
            .active_sync()
            .map(|profile| profile.server_url.trim_end_matches('/').to_string())
            .unwrap_or_default();
        (
            app.db
                .as_ref()
                .expect("local web server requires a database")
                .clone(),
            endpoint,
        )
    };
    for (repo, number) in keys {
        if *number <= 0 {
            return Err(ApiError::bad_request("invalid pull request number"));
        }
        let exists = db.pr_exists(repo, *number).map_err(ApiError::internal)?;
        if !exists {
            return Err(ApiError::not_found(format!(
                "pull request {repo} #{number} not found"
            )));
        }
    }
    for (repo, number) in keys {
        for (field, value) in &fields {
            db.local_pr_update_scoped(
                &endpoint,
                LOCAL_SYNC_GENERATION,
                repo,
                *number,
                field,
                value,
            )
            .map_err(ApiError::internal)?;
        }
    }
    worker::reload_rows_global(&state.app);
    state.events.simple("rows_changed");
    state.events.simple("needs_you_changed");
    Ok(())
}

async fn patch_pr(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    Json(changes): Json<PrChanges>,
) -> ApiResult<Json<Value>> {
    let repo = repo_name(&owner, &repo)?;
    apply_changes(&state, &[(repo, number)], &changes)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Deserialize)]
struct BatchPrKey {
    repo: String,
    number: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchPatch {
    keys: Vec<BatchPrKey>,
    changes: PrChanges,
}

fn parse_pr_keys(keys: Vec<BatchPrKey>) -> ApiResult<Vec<(String, i64)>> {
    if keys.is_empty() || keys.len() > MAX_BATCH_KEYS {
        return Err(ApiError::bad_request(
            "keys must contain between 1 and 100 items",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut parsed = Vec::new();
    for key in keys {
        if key.number <= 0 {
            return Err(ApiError::bad_request("invalid pull request number"));
        }
        let Some((owner, repo)) = key.repo.split_once('/') else {
            return Err(ApiError::bad_request("invalid repository"));
        };
        let repo = repo_name(owner, repo)?;
        if seen.insert((repo.clone(), key.number)) {
            parsed.push((repo, key.number));
        }
    }
    Ok(parsed)
}

async fn patch_prs(
    State(state): State<WebState>,
    Json(body): Json<BatchPatch>,
) -> ApiResult<Json<Value>> {
    let keys = parse_pr_keys(body.keys)?;
    apply_changes(&state, &keys, &body.changes)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchKeys {
    keys: Vec<BatchPrKey>,
}

async fn delete_local_prs(
    State(state): State<WebState>,
    Json(body): Json<BatchKeys>,
) -> ApiResult<Json<Value>> {
    let keys = parse_pr_keys(body.keys)?;
    let db = {
        let app = state.app.lock_recover();
        if app.cfg.active_profile != "local" {
            return Err(ApiError::forbidden(
                "local deletion requires the local profile",
            ));
        }
        app.db
            .as_ref()
            .expect("local web server requires a database")
            .clone()
    };
    let deleted = db.delete_prs(&keys).map_err(ApiError::internal)?;
    {
        let mut app = state.app.lock_recover();
        app.selection.retain(|key| !keys.contains(key));
        if app.selected.as_ref().is_some_and(|key| keys.contains(key)) {
            app.selected = None;
        }
    }
    worker::reload_rows_global(&state.app);
    state.events.simple("rows_changed");
    state.events.simple("bootstrap_changed");
    Ok(Json(json!({"deleted": deleted})))
}

async fn clear_tombstones(State(state): State<WebState>) -> ApiResult<Json<Value>> {
    let db = {
        let app = state.app.lock_recover();
        if app.cfg.active_profile != "local" {
            return Err(ApiError::forbidden(
                "clearing deletion records requires the local profile",
            ));
        }
        app.db
            .as_ref()
            .expect("local web server requires a database")
            .clone()
    };
    let cleared = db.clear_tombstones().map_err(ApiError::internal)?;
    state.events.simple("bootstrap_changed");
    Ok(Json(json!({"cleared": cleared})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyToProfile {
    target: String,
    keys: Vec<BatchPrKey>,
}

async fn copy_to_profile(
    State(state): State<WebState>,
    Json(body): Json<CopyToProfile>,
) -> ApiResult<StatusCode> {
    let keys = parse_pr_keys(body.keys)?;
    let db = {
        let app = state.app.lock_recover();
        let valid_target = app.cfg.has_profile(&body.target)
            && (body.target == "local" || pr_desk_rs::config::valid_profile_name(&body.target));
        if !valid_target {
            return Err(ApiError::bad_request("unknown or invalid target profile"));
        }
        if body.target == app.cfg.active_profile {
            return Err(ApiError::bad_request(
                "target profile must differ from the active profile",
            ));
        }
        app.db
            .as_ref()
            .expect("local web server requires a database")
            .clone()
    };
    for (repo, number) in &keys {
        if !db.pr_exists(repo, *number).map_err(ApiError::internal)? {
            return Err(ApiError::not_found(format!(
                "pull request {repo} #{number} not found"
            )));
        }
    }
    send_command(
        &state,
        Cmd::CopyToProfile {
            target: body.target,
            keys,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportPr {
    url: String,
}

async fn import_pr(
    State(state): State<WebState>,
    Json(body): Json<ImportPr>,
) -> ApiResult<StatusCode> {
    let (repo, number) = github::parse_pr_url(&body.url)
        .ok_or_else(|| ApiError::bad_request("invalid GitHub pull request URL"))?;
    let url = format!("https://github.com/{repo}/pull/{number}");
    send_command(
        &state,
        Cmd::AddNotifReview {
            repo,
            number,
            title: String::new(),
            url,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

async fn run_review(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    send_command(&state, Cmd::RunReview { repo, number })?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrLiveRequest {
    parts: u8,
    #[serde(default)]
    diff: bool,
    #[serde(default)]
    heal_meta: bool,
}

async fn fetch_pr_live(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    Json(body): Json<PrLiveRequest>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    if body.parts & !(PART_CONVO | PART_FILES | PART_CHECKS) != 0 {
        return Err(ApiError::bad_request("invalid live parts"));
    }
    if body.parts == 0 && !body.diff && !body.heal_meta {
        return Err(ApiError::bad_request("no live data requested"));
    }
    if body.heal_meta {
        send_command(
            &state,
            Cmd::FetchPrMeta {
                repo: repo.clone(),
                number,
            },
        )?;
    }
    if body.parts != 0 {
        send_command(
            &state,
            Cmd::FetchPrLive {
                repo: repo.clone(),
                number,
                parts: body.parts,
            },
        )?;
    }
    if body.diff {
        send_command(&state, Cmd::FetchDiff { repo, number })?;
    }
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRunRequest {
    kind: String,
}

async fn start_agent_run(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    Json(body): Json<AgentRunRequest>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let command = match body.kind.as_str() {
        "initial" => Cmd::StartAgentReview { repo, number },
        "rereview" => Cmd::RereviewAgent { repo, number },
        _ => {
            return Err(ApiError::bad_request(
                "agent run kind must be initial or rereview",
            ));
        }
    };
    send_command(&state, command)?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Clone, Copy)]
enum AgentOperation {
    Cancel,
    Acknowledge,
}

fn run_agent_operation(
    state: &WebState,
    owner: &str,
    repo: &str,
    number: i64,
    operation: AgentOperation,
) -> ApiResult<StatusCode> {
    let repo = repo_name(owner, repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let command = match operation {
        AgentOperation::Cancel => Cmd::CancelAgentRun { repo, number },
        AgentOperation::Acknowledge => Cmd::AcknowledgeAgentReview { repo, number },
    };
    send_command(state, command)?;
    Ok(StatusCode::ACCEPTED)
}

async fn cancel_agent_review(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    run_agent_operation(&state, &owner, &repo, number, AgentOperation::Cancel)
}

async fn acknowledge_agent_review(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    run_agent_operation(&state, &owner, &repo, number, AgentOperation::Acknowledge)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentDecisionAnswer {
    answer: String,
    execute: bool,
}

async fn answer_agent_decision(
    State(state): State<WebState>,
    Path((owner, repo, number, decision_id)): Path<(String, String, i64, i64)>,
    Json(body): Json<AgentDecisionAnswer>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    if decision_id <= 0 {
        return Err(ApiError::bad_request("invalid agent decision id"));
    }
    if body.answer.trim().is_empty() || body.answer.len() > MAX_KIMI_INPUT {
        return Err(ApiError::bad_request(
            "answer must be nonempty and at most 16384 bytes",
        ));
    }
    let decision = cloned_db(&state.app)
        .list_agent_decisions(&repo, number)
        .map_err(ApiError::internal)?
        .into_iter()
        .find(|decision| decision["id"].as_i64() == Some(decision_id))
        .ok_or_else(|| ApiError::not_found("agent decision not found for this pull request"))?;
    if decision["status"].as_str() != Some("open") {
        return Err(ApiError::conflict("agent decision is not open"));
    }
    let scope = {
        let app = state.app.lock_recover();
        (app.cfg.active_profile.clone(), app.profile_generation)
    };
    send_command(
        &state,
        Cmd::AnswerAgentDecision {
            repo,
            number,
            decision_id,
            answer: body.answer,
            execute: body.execute,
            scope: Some(scope),
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentFindingChange {
    human_status: String,
}

async fn set_agent_finding_status(
    State(state): State<WebState>,
    Path((owner, repo, number, finding_id)): Path<(String, String, i64, i64)>,
    Json(body): Json<AgentFindingChange>,
) -> ApiResult<StatusCode> {
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    if finding_id <= 0 {
        return Err(ApiError::bad_request("invalid agent finding id"));
    }
    if !matches!(
        body.human_status.as_str(),
        "accepted" | "dismissed" | "undecided"
    ) {
        return Err(ApiError::bad_request("invalid finding human status"));
    }
    let exists = cloned_db(&state.app)
        .list_agent_findings(&repo, number)
        .map_err(ApiError::internal)?
        .iter()
        .any(|finding| finding["id"].as_i64() == Some(finding_id));
    if !exists {
        return Err(ApiError::not_found(
            "agent finding not found for this pull request",
        ));
    }
    let scope = {
        let app = state.app.lock_recover();
        (app.cfg.active_profile.clone(), app.profile_generation)
    };
    send_command(
        &state,
        Cmd::SetFindingHumanStatus {
            repo,
            number,
            finding_id,
            status: body.human_status,
            scope: Some(scope),
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

fn needs_you_json(row: &NeedsYouRow) -> Value {
    json!({
        "kind": row.kind,
        "repo": row.repo,
        "number": row.number,
        "title": row.title,
        "detail": row.detail,
        "run_id": row.run_id,
        "decision_id": row.decision_id,
        "decision_kind": row.decision_kind,
        "options": row.options.iter().map(|(id, label)| json!({
            "id": id,
            "label": label,
        })).collect::<Vec<_>>(),
    })
}

fn load_needs_you(db: &Db) -> anyhow::Result<Vec<NeedsYouRow>> {
    let mut rows = Vec::new();
    for review in db.list_needs_you()? {
        let repo = review["repo"].as_str().unwrap_or("").to_string();
        let number = review["number"].as_i64().unwrap_or(0);
        let reasons = review["reasons"].as_array().cloned().unwrap_or_default();
        if reasons.iter().any(|reason| reason == "open_decision") {
            for decision in db
                .list_agent_decisions(&repo, number)?
                .into_iter()
                .filter(|decision| decision["status"].as_str() == Some("open"))
            {
                let decision = agent_decision_row(&decision);
                rows.push(NeedsYouRow {
                    kind: "decision".into(),
                    repo: repo.clone(),
                    number,
                    title: decision.title.clone(),
                    detail: decision.context.clone(),
                    run_id: decision.run_id,
                    decision_id: decision.id,
                    decision_kind: decision.kind.clone(),
                    options: decision.options,
                });
            }
        }
        for (reason, kind) in [
            ("unacknowledged", "completed"),
            ("failed", "failed"),
            ("stale", "stale"),
            ("ci_failure", "ci_failure"),
        ] {
            if !reasons.iter().any(|value| value == reason) {
                continue;
            }
            let title = match kind {
                "failed" => review["error"].as_str().unwrap_or("agent review failed"),
                "stale" => "PR has new commits",
                "ci_failure" => "CI failed on the reviewed head",
                _ => review["summary"]
                    .as_str()
                    .unwrap_or("agent review completed"),
            };
            rows.push(NeedsYouRow {
                kind: kind.into(),
                repo: repo.clone(),
                number,
                title: title.chars().take(240).collect(),
                detail: review["validation"].as_str().unwrap_or("").into(),
                run_id: review["active_run_id"].as_i64().unwrap_or(0),
                ..Default::default()
            });
        }
    }
    Ok(rows)
}

async fn needs_you(State(state): State<WebState>) -> ApiResult<Json<Vec<Value>>> {
    let rows = load_needs_you(&cloned_db(&state.app)).map_err(ApiError::internal)?;
    Ok(Json(rows.iter().map(needs_you_json).collect()))
}

#[derive(Clone, Copy)]
enum Operation {
    Refresh,
    Sync,
    Assigned,
}

fn begin_operation(state: &WebState, operation: Operation) -> ApiResult<()> {
    let command = {
        let mut app = state.app.lock_recover();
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
    if let Err(error) = send_command(state, command) {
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

async fn refresh_all(State(state): State<WebState>) -> ApiResult<StatusCode> {
    begin_operation(&state, Operation::Refresh)?;
    Ok(StatusCode::ACCEPTED)
}

async fn sync(State(state): State<WebState>) -> ApiResult<StatusCode> {
    begin_operation(&state, Operation::Sync)?;
    Ok(StatusCode::ACCEPTED)
}

async fn sync_assigned(State(state): State<WebState>) -> ApiResult<StatusCode> {
    begin_operation(&state, Operation::Assigned)?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileSwitch {
    name: String,
}

async fn switch_profile(
    State(state): State<WebState>,
    Json(body): Json<ProfileSwitch>,
) -> ApiResult<StatusCode> {
    let valid = {
        let app = state.app.lock_recover();
        app.cfg.has_profile(&body.name)
            && (body.name == "local" || pr_desk_rs::config::valid_profile_name(&body.name))
    };
    if !valid {
        return Err(ApiError::bad_request("unknown or invalid profile"));
    }
    send_command(&state, Cmd::SwitchProfile(body.name))?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AvatarQuery {
    kind: Option<String>,
}

fn valid_avatar_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

async fn avatar(Path(name): Path<String>, Query(query): Query<AvatarQuery>) -> ApiResult<Response> {
    if !valid_avatar_name(&name) {
        return Err(ApiError::bad_request("invalid avatar name"));
    }
    let path = match query.kind.as_deref() {
        None | Some("user") => crate::avatars::avatar_path(&name),
        Some("org") => crate::avatars::org_icon_path(&name),
        Some(_) => return Err(ApiError::bad_request("avatar kind must be user or org")),
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(([(CONTENT_TYPE, "image/png")], bytes).into_response()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(ApiError::not_found("avatar not found"))
        }
        Err(error) => Err(ApiError::internal(error)),
    }
}

async fn inbox(State(state): State<WebState>) -> Json<Value> {
    let app = state.app.lock_recover();
    Json(json!({
        "rows": app.inbox,
        "has_more": app.inbox_has_more,
        "page": app.inbox_page,
        "loading": app.inbox_fetching || app.inbox_loading_more,
        "all": app.inbox_all,
    }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxRefresh {
    all: Option<bool>,
    more: Option<bool>,
}

async fn refresh_inbox(
    State(state): State<WebState>,
    Json(body): Json<InboxRefresh>,
) -> ApiResult<StatusCode> {
    if let Some(all) = body.all {
        let mut app = state.app.lock_recover();
        if app.inbox_all != all {
            app.inbox_all = all;
            app.inbox_page = 1;
            app.inbox_has_more = false;
        }
    }
    send_command(
        &state,
        if body.more.unwrap_or(false) {
            Cmd::FetchInboxMore
        } else {
            Cmd::FetchInbox
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

fn valid_thread_id(thread_id: &str) -> bool {
    !thread_id.is_empty()
        && thread_id.len() <= 128
        && thread_id.bytes().all(|byte| byte.is_ascii_digit())
}

async fn mark_notification_read(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<StatusCode> {
    if !valid_thread_id(&thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    send_command(&state, Cmd::MarkNotifRead(thread_id))?;
    Ok(StatusCode::ACCEPTED)
}

async fn mark_all_notifications_read(State(state): State<WebState>) -> ApiResult<StatusCode> {
    send_command(&state, Cmd::MarkAllNotifsRead)?;
    Ok(StatusCode::ACCEPTED)
}

async fn inbox_add_review(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<StatusCode> {
    if !valid_thread_id(&thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    let notification = {
        let app = state.app.lock_recover();
        app.inbox
            .iter()
            .find(|row| row["id"].as_str() == Some(thread_id.as_str()))
            .cloned()
    }
    .ok_or_else(|| ApiError::not_found("notification thread not found"))?;
    if notification["kind"].as_str() != Some("PullRequest") {
        return Err(ApiError::bad_request("notification is not a pull request"));
    }
    let repo = notification["repo"].as_str().unwrap_or("").to_string();
    let url = notification["url"].as_str().unwrap_or("").to_string();
    let number = crate::state::notif_url_number(&url)
        .filter(|number| *number > 0)
        .ok_or_else(|| ApiError::bad_request("notification has no pull request number"))?;
    send_command(
        &state,
        Cmd::AddNotifReview {
            repo,
            number,
            title: notification["title"].as_str().unwrap_or("").to_string(),
            url,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

fn notification_identity(app: &App, thread_id: &str) -> ApiResult<(String, i64, String, String)> {
    let notification = app
        .inbox
        .iter()
        .find(|row| row["id"].as_str() == Some(thread_id))
        .ok_or_else(|| ApiError::not_found("notification thread not found"))?;
    let repo = notification["repo"].as_str().unwrap_or("");
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| ApiError::bad_request("notification has an invalid repository"))?;
    let repo = repo_name(owner, name)?;
    let url = notification["url"].as_str().unwrap_or("").to_string();
    let number = crate::state::notif_url_number(&url)
        .filter(|number| *number > 0)
        .ok_or_else(|| ApiError::bad_request("notification has no item number"))?;
    let kind = notification["kind"].as_str().unwrap_or("").to_string();
    if kind.is_empty() {
        return Err(ApiError::bad_request("notification has no item kind"));
    }
    Ok((repo, number, kind, url))
}

fn cache_notif_detail(state: &WebState, thread_id: String, detail: Value) {
    let mut cache = state.notif_details.lock_recover();
    if cache.len() >= MAX_NOTIF_DETAIL_CACHE && !cache.contains_key(&thread_id) {
        cache.clear();
    }
    cache.insert(thread_id, detail);
}

async fn request_notification_detail(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<StatusCode> {
    if !valid_thread_id(&thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    let (repo, number, kind, _) = notification_identity(&state.app.lock_recover(), &thread_id)?;
    cache_notif_detail(
        &state,
        thread_id.clone(),
        json!({
            "thread_id": thread_id,
            "repo": repo,
            "number": number,
            "status": "loading",
        }),
    );
    if let Err(error) = send_command(
        &state,
        Cmd::FetchNotifDetail {
            thread_id: thread_id.clone(),
            repo: repo.clone(),
            number,
            kind,
        },
    ) {
        state.notif_details.lock_recover().remove(&thread_id);
        return Err(error);
    }
    state
        .events
        .notification(thread_id, repo, number, "loading");
    Ok(StatusCode::ACCEPTED)
}

async fn notification_detail(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<Json<Value>> {
    if !valid_thread_id(&thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    state
        .notif_details
        .lock_recover()
        .get(&thread_id)
        .cloned()
        .map(Json)
        .ok_or_else(|| ApiError::not_found("notification detail is not available"))
}

fn convo_json(entries: &[crate::state::PlainConvoEntry]) -> Vec<Value> {
    entries
        .iter()
        .map(|entry| {
            json!({
                "kind": entry.kind,
                "author": entry.author,
                "time": entry.time,
                "text": entry.text,
            })
        })
        .collect()
}

fn notification_diff_json(files: Vec<crate::state::DiffFileData>) -> Vec<Value> {
    files
        .into_iter()
        .map(|file| {
            let lines = file
                .lines
                .into_iter()
                .map(|(kind, text, number)| {
                    let kind = match kind {
                        diffview::LineKind::Add => "add",
                        diffview::LineKind::Del => "del",
                        diffview::LineKind::Hunk => "hunk",
                        diffview::LineKind::Meta => "meta",
                        diffview::LineKind::Ctx => "ctx",
                    };
                    json!({"kind": kind, "text": text, "number": number})
                })
                .collect::<Vec<_>>();
            json!({
                "path": file.path,
                "expanded": file.expanded,
                "lines": lines,
            })
        })
        .collect()
}

fn process_notif_detail(
    state: &WebState,
    thread_id: String,
    repo: String,
    number: i64,
    convo: Vec<crate::state::PlainConvoEntry>,
    files_json: String,
    diff_files: Vec<crate::state::DiffFileData>,
) {
    let files = serde_json::from_str::<Value>(&files_json)
        .ok()
        .filter(|value| value.is_array())
        .unwrap_or_else(|| json!([]));
    cache_notif_detail(
        state,
        thread_id.clone(),
        json!({
            "thread_id": thread_id,
            "repo": repo,
            "number": number,
            "status": "ready",
            "convo": convo_json(&convo),
            "files": files,
            "diff": notification_diff_json(diff_files),
        }),
    );
    state.events.notification(thread_id, repo, number, "ready");
}

fn process_notif_detail_failed(
    state: &WebState,
    thread_id: String,
    repo: String,
    number: i64,
    error: String,
) {
    cache_notif_detail(
        state,
        thread_id.clone(),
        json!({
            "thread_id": thread_id,
            "repo": repo,
            "number": number,
            "status": "failed",
            "error": error,
        }),
    );
    state.events.notification(thread_id, repo, number, "failed");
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
                        WebEvent {
                            seq,
                            kind: "resync".into(),
                            repo: None,
                            number: None,
                            head_sha: None,
                            text: None,
                            status: None,
                            log: None,
                            thread_id: None,
                            open_count: None,
                        }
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
        let is_exit = matches!(event, PtyEvent::Exit(_));
        if !send_pty_event(&mut socket, event).await || is_exit {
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
        .route(
            "/api/v1/prs",
            get(list_prs).patch(patch_prs).delete(delete_local_prs),
        )
        .route("/api/v1/prs/import", post(import_pr))
        .route("/api/v1/prs/copy", post(copy_to_profile))
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}",
            get(pr_detail).patch(patch_pr),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/refresh",
            post(refresh_pr),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/live",
            post(fetch_pr_live),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/review",
            post(run_review),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/agent-review/runs",
            post(start_agent_run),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/agent-review/run",
            delete(cancel_agent_review),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/agent-review/acknowledge",
            post(acknowledge_agent_review),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/agent-review/decisions/{decision_id}",
            post(answer_agent_decision),
        )
        .route(
            "/api/v1/prs/{owner}/{repo}/{number}/agent-review/findings/{finding_id}",
            axum::routing::patch(set_agent_finding_status),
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
        .route("/api/v1/needs-you", get(needs_you))
        .route("/api/v1/refresh", post(refresh_all))
        .route("/api/v1/sync", post(sync))
        .route("/api/v1/sync-assigned", post(sync_assigned))
        .route("/api/v1/profile", post(switch_profile))
        .route("/api/v1/tombstones", delete(clear_tombstones))
        .route("/api/v1/avatars/{name}", get(avatar))
        .route("/api/v1/inbox", get(inbox))
        .route("/api/v1/inbox/refresh", post(refresh_inbox))
        .route("/api/v1/inbox/read-all", post(mark_all_notifications_read))
        .route(
            "/api/v1/inbox/{thread_id}/detail",
            get(notification_detail).post(request_notification_detail),
        )
        .route(
            "/api/v1/inbox/{thread_id}/read",
            post(mark_notification_read),
        )
        .route(
            "/api/v1/inbox/{thread_id}/add-review",
            post(inbox_add_review),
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

enum EmbeddedEvent {
    Worker(Msg),
    InboxChanged,
    NeedsYouChanged,
}

impl EmbeddedEvent {
    fn from_worker(msg: &Msg) -> Option<Self> {
        let lightweight = match msg {
            Msg::Rows(_) => Msg::Rows(Vec::new()),
            Msg::Panel(panel) => Msg::PanelLive {
                repo: panel.repo.clone(),
                number: panel.number,
                ci: None,
                state: None,
                updated: None,
                head_sha: Some(panel.head_sha.clone()),
                convo: None,
                checks_json: None,
                files_json: None,
            },
            Msg::PanelLive {
                repo,
                number,
                head_sha,
                ..
            } => Msg::PanelLive {
                repo: repo.clone(),
                number: *number,
                ci: None,
                state: None,
                updated: None,
                head_sha: head_sha.clone(),
                convo: None,
                checks_json: None,
                files_json: None,
            },
            Msg::DiffParsed {
                repo,
                number,
                head_sha,
                ..
            } => Msg::DiffParsed {
                repo: repo.clone(),
                number: *number,
                head_sha: head_sha.clone(),
                files: Vec::new(),
            },
            Msg::InboxRows(_) => return Some(Self::InboxChanged),
            Msg::ReviewProgress {
                repo,
                number,
                text,
                log,
            } => Msg::ReviewProgress {
                repo: repo.clone(),
                number: *number,
                text: text.clone(),
                log: log.clone(),
            },
            Msg::ReviewDone { repo, number } => Msg::ReviewDone {
                repo: repo.clone(),
                number: *number,
            },
            Msg::ReviewFailed { repo, number, err } => Msg::ReviewFailed {
                repo: repo.clone(),
                number: *number,
                err: err.clone(),
            },
            Msg::Status(text) => Msg::Status(text.clone()),
            Msg::RefreshDone(open_count) => Msg::RefreshDone(*open_count),
            Msg::SyncFinished => Msg::SyncFinished,
            Msg::AgentReviewUpdated {
                profile,
                repo,
                number,
            } => Msg::AgentReviewUpdated {
                profile: profile.clone(),
                repo: repo.clone(),
                number: *number,
            },
            Msg::NeedsYouLoaded(_) => return Some(Self::NeedsYouChanged),
            Msg::ConvoAvatars { repo, number } => Msg::ConvoAvatars {
                repo: repo.clone(),
                number: *number,
            },
            Msg::NotifDetail {
                thread_id,
                repo,
                number,
                convo,
                files_json,
                diff_files,
            } => Msg::NotifDetail {
                thread_id: thread_id.clone(),
                repo: repo.clone(),
                number: *number,
                convo: convo.clone(),
                files_json: files_json.clone(),
                diff_files: diff_files.clone(),
            },
            Msg::NotifDetailFailed {
                thread_id,
                repo,
                number,
                err,
            } => Msg::NotifDetailFailed {
                thread_id: thread_id.clone(),
                repo: repo.clone(),
                number: *number,
                err: err.clone(),
            },
            Msg::Profiles { active, .. } => Msg::Profiles {
                names: Vec::new(),
                active: active.clone(),
            },
            Msg::ClosePanel => Msg::ClosePanel,
            Msg::InboxLoading(_) => Msg::InboxLoading(false),
            Msg::StatusBarRefresh => Msg::StatusBarRefresh,
            _ => return None,
        };
        Some(Self::Worker(lightweight))
    }

    fn process(self, state: &WebState) {
        match self {
            Self::Worker(msg) => process_worker_message(state, msg),
            Self::InboxChanged => state.events.simple("inbox_changed"),
            Self::NeedsYouChanged => state.events.simple("needs_you_changed"),
        }
    }
}

pub(crate) struct EmbeddedServer {
    state: WebState,
    address: SocketAddr,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    event_tx: Option<std_mpsc::Sender<EmbeddedEvent>>,
    event_thread: Option<std::thread::JoinHandle<()>>,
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

    pub(crate) fn forward(&self, msg: &Msg) {
        let Some(tx) = self.event_tx.as_ref() else {
            return;
        };
        let Some(event) = EmbeddedEvent::from_worker(msg) else {
            return;
        };
        let _ = tx.send(event);
    }

    pub(crate) fn stop(mut self) -> anyhow::Result<()> {
        self.stop_inner()
    }

    fn stop_inner(&mut self) -> anyhow::Result<()> {
        self.event_tx = None;
        let event_panicked = self
            .event_thread
            .take()
            .is_some_and(|thread| thread.join().is_err());
        let _ = self.state.shutdown_tx.send(true);
        self.state.kimi.shutdown();
        if let Some(thread) = self.thread.take() {
            match thread.join() {
                Ok(result) => result?,
                Err(_) => anyhow::bail!("embedded web server thread panicked"),
            }
        }
        anyhow::ensure!(!event_panicked, "embedded web event thread panicked");
        Ok(())
    }
}

impl Drop for EmbeddedServer {
    fn drop(&mut self) {
        let _ = self.stop_inner();
    }
}

fn join_failed_start_in_background(
    thread: std::thread::JoinHandle<std::io::Result<()>>,
) -> Option<std::thread::JoinHandle<()>> {
    match std::thread::Builder::new()
        .name("pr-desk-web-start-cleanup".into())
        .spawn(move || {
            let _ = thread.join();
        }) {
        Ok(thread) => Some(thread),
        Err(error) => {
            tracing::warn!("无法创建 Web UI 启动清理线程: {error}");
            None
        }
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

pub(crate) fn start_embedded_with_dist(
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
    anyhow::ensure!(
        app.lock_recover().db.is_some(),
        "embedded Web UI requires the local backend"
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
    let (event_tx, event_rx) = std_mpsc::channel::<EmbeddedEvent>();
    let event_state = state.clone();
    let event_thread = match std::thread::Builder::new()
        .name("pr-desk-web-events".into())
        .spawn(move || {
            while let Ok(event) = event_rx.recv() {
                event.process(&event_state);
            }
        }) {
        Ok(thread) => thread,
        Err(error) => {
            let _ = state.shutdown_tx.send(true);
            let _ = join_failed_start_in_background(thread);
            return Err(error.into());
        }
    };
    Ok(EmbeddedServer {
        state,
        address,
        error,
        thread: Some(thread),
        event_tx: Some(event_tx),
        event_thread: Some(event_thread),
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
        let (db, sources) = {
            let app_guard = app.lock_recover();
            (
                app_guard
                    .db
                    .as_ref()
                    .expect("local web server requires a database")
                    .clone(),
                list_sources(&app_guard.cfg),
            )
        };
        let rows = db.list_prs(sources)?;
        {
            let mut app_guard = app.lock_recover();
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
        begin_operation(&state, Operation::Refresh)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        begin_operation(&state, Operation::Sync).map_err(|error| anyhow::anyhow!(error.message))?;
        let auto_state = state.clone();
        let auto = tokio::spawn(async move {
            loop {
                let minutes = auto_state.app.lock_recover().cfg.poll_interval_min;
                tokio::time::sleep(Duration::from_secs(
                    normalize_poll_interval_min(minutes) * 60,
                ))
                .await;
                let _ = begin_operation(&auto_state, Operation::Sync);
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
            .as_ref()
            .expect("local web server requires a database")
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

    fn insert_agent_records(fixture: &Fixture, number: i64) -> (i64, i64) {
        let app = fixture.state.app.lock_recover();
        let db = app
            .db
            .as_ref()
            .expect("local web server requires a database");
        let conn = db.conn();
        conn.execute(
            "INSERT INTO agent_reviews(
                    repo, number, reviewed_head_sha, status, verdict, summary, validation, updated_at
                 ) VALUES ('o/r', ?1, 'head-1', 'waiting_decision', 'comment', 'agent summary', 'checked', '2026-01-02T00:00:00Z')",
            rusqlite::params![number],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_findings(
                    repo, number, fingerprint, severity, path, title, status, human_status
                 ) VALUES ('o/r', ?1, 'finding-key', 'warning', 'src/lib.rs', 'finding title', 'open', 'undecided')",
            rusqlite::params![number],
        )
        .unwrap();
        let finding_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO agent_decisions(
                    repo, number, kind, title, context, options_json, status
                 ) VALUES ('o/r', ?1, 'clarification', 'decision title', 'decision context', '[{\"id\":\"yes\",\"label\":\"Yes\"}]', 'open')",
            rusqlite::params![number],
        )
        .unwrap();
        (finding_id, conn.last_insert_rowid())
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

    #[tokio::test]
    async fn bootstrap_github_configuration_tracks_token_not_repositories() {
        let fixture = test_fixture();
        fixture.state.app.lock_recover().cfg.repos = vec!["o/r".into()];
        let app = router(fixture.state.clone(), None);

        let without_token = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/bootstrap",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(
            response_json(without_token).await["github_configured"],
            false
        );

        fixture.state.app.lock_recover().cfg.github_token = Some("placeholder".into());
        let with_token = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/bootstrap",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(response_json(with_token).await["github_configured"], true);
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
        assert_eq!(bootstrap["protocol_version"], PROTOCOL_VERSION);
        assert_eq!(bootstrap["profile_generation"], 1);
        assert!(bootstrap["last_sync"].is_null());
        assert_eq!(bootstrap["github_configured"], false);
        assert!(
            bootstrap["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "agent_review")
        );
        assert_eq!(bootstrap["kimi_enabled"], false);
        assert!(bootstrap["profiles"].is_array());
        for secret in [
            "github_token",
            "sync_token",
            "remote_backend_token",
            "web_token",
        ] {
            assert!(bootstrap.get(secret).is_none());
        }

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
        insert_agent_records(&fixture, 7);
        let diff = "diff --git a/a.txt b/a.txt\nindex 111..222 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n-old\n+new\n same\ndiff --git a/b.txt b/b.txt\nnew file mode 100644\n--- /dev/null\n+++ b/b.txt\n@@ -0,0 +1 @@\n+second\n";
        let extras = json!({
            "reviews": [{"author": "reviewer", "submitted_at": "2026-01-01T00:00:00Z", "body": "looks good"}],
            "check_runs": [{"name": "test", "status": "completed", "conclusion": "success"}]
        })
        .to_string();
        {
            let app = fixture.state.app.lock_recover();
            app.db
                .as_ref()
                .expect("local web server requires a database")
                .put_diff_for_head("o/r", 7, "head-1", diff)
                .unwrap();
            app.db
                .as_ref()
                .expect("local web server requires a database")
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
                .as_ref()
                .expect("local web server requires a database")
                .conn()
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
        assert_eq!(detail["checks"][0]["name"], "test");
        assert_eq!(detail["files"][0]["path"], "a.txt");
        assert_eq!(detail["review"]["has"], true);
        assert_eq!(detail["review_raw"]["summary"], "solid");
        assert_eq!(detail["agent_review"]["has"], true);
        assert_eq!(detail["agent_review"]["summary"], "agent summary");
        assert_eq!(
            detail["agent_review"]["findings"][0]["title"],
            "finding title"
        );
        assert_eq!(
            detail["agent_review"]["decisions"][0]["options"][0]["id"],
            "yes"
        );
        assert_eq!(detail["importance"]["score"], 7.5);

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
        assert_eq!(page["total"], 8);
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

    #[test]
    fn diff_page_numbers_only_the_selected_file() {
        let mut diff = String::new();
        for file in 0..3 {
            diff.push_str(&format!(
                "diff --git a/file-{file} b/file-{file}\n--- a/file-{file}\n+++ b/file-{file}\n@@ -1,40 +1,40 @@\n"
            ));
            for line in 0..40 {
                diff.push_str(&format!("+file-{file}-line-{line}\n"));
            }
        }
        let page = diff_page(&diff, "head-large".into(), 2, 24, 5).unwrap();
        assert_eq!(page["path"], "file-2");
        assert_eq!(page["head_sha"], "head-large");
        assert_eq!(page["total"], 44);
        assert_eq!(page["offset"], 24);
        assert_eq!(page["limit"], 5);
        assert_eq!(page["lines"].as_array().unwrap().len(), 5);
        assert_eq!(page["lines"][0]["kind"], "add");
        assert_eq!(page["lines"][0]["text"], "+file-2-line-20");
        assert_eq!(page["lines"][0]["number"], 21);
        assert_eq!(page["lines"][4]["text"], "+file-2-line-24");
    }

    #[tokio::test]
    async fn mutations_update_real_db_outbox_and_emit_invalidation() {
        let fixture = test_fixture();
        insert_pr(&fixture, 1);
        insert_pr(&fixture, 2);
        insert_pr(&fixture, 3);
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
            let row = app
                .db
                .as_ref()
                .expect("local web server requires a database")
                .get_pr_full("o/r", 1)
                .unwrap()
                .unwrap();
            assert_eq!(row["pinned"], 1);
            assert_eq!(row["on_board"], 1);
            assert_eq!(row["priority"], 3);
            assert_eq!(row["status"], "reviewed");
            assert_eq!(
                app.db
                    .as_ref()
                    .expect("local web server requires a database")
                    .outbox_drain_for_sync("")
                    .unwrap()
                    .len(),
                4
            );
        }
        let first = events.try_recv().unwrap();
        assert_eq!(first.kind, "rows_changed");
        let second = events.try_recv().unwrap();
        assert_eq!(second.kind, "needs_you_changed");
        assert!(events.try_recv().is_err());
        let rows = fixture.state.app.lock_recover().rows.clone();
        process_worker_message(&fixture.state, Msg::Rows(rows));
        let reloaded = events.try_recv().unwrap();
        assert_eq!(reloaded.kind, "rows_changed");
        assert!(reloaded.seq > second.seq);

        let batch = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                "/api/v1/prs",
                json!({
                    "keys": [
                        {"repo": "o/r", "number": 1},
                        {"repo": "o/r", "number": 2},
                        {"repo": "o/r", "number": 3}
                    ],
                    "changes": {"status": "rejected"}
                }),
            ))
            .await
            .unwrap();
        assert_eq!(batch.status(), StatusCode::OK);
        let app_state = fixture.state.app.lock_recover();
        assert_eq!(
            app_state
                .db
                .as_ref()
                .expect("local web server requires a database")
                .get_pr_full("o/r", 2)
                .unwrap()
                .unwrap()["status"],
            "rejected"
        );
        assert_eq!(
            app_state
                .db
                .as_ref()
                .expect("local web server requires a database")
                .outbox_drain_for_sync("")
                .unwrap()
                .len(),
            7
        );
        drop(app_state);
        assert_eq!(events.try_recv().unwrap().kind, "rows_changed");
        assert_eq!(events.try_recv().unwrap().kind, "needs_you_changed");
        assert!(events.try_recv().is_err());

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
                .as_ref()
                .expect("local web server requires a database")
                .outbox_drain_for_sync("")
                .unwrap()
                .len(),
            7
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
        assert!(matches!(fixture.cmd_rx.try_recv().unwrap(), Cmd::Sync));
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
            Cmd::AddNotifReview {
                repo, number, url, ..
            } => {
                assert_eq!(repo, "o/r");
                assert_eq!(number, 4);
                assert_eq!(url, "https://github.com/o/r/pull/4");
            }
            _ => panic!("unexpected command"),
        }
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
                text: "started".into(),
                log: vec!["started".into()],
            },
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "review_progress");
        assert_eq!(event.log, Some(vec!["started".into()]));

        process_worker_message(
            &fixture.state,
            Msg::ReviewProgress {
                repo: "o/r".into(),
                number: 7,
                text: "halfway".into(),
                log: vec!["started".into(), "halfway".into()],
            },
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, "review_progress");
        assert_eq!(event.head_sha.as_deref(), Some("head-1"));
        assert_eq!(
            event.log,
            Some(vec!["started".to_string(), "halfway".to_string()])
        );
        let snapshot = worker::assemble_detail(&fixture.state.app, "o/r", 7)
            .unwrap()
            .unwrap();
        let detail = detail_json(&fixture.state, snapshot);
        assert_eq!(detail["review_status"], "running");
        assert_eq!(detail["review_progress"], "halfway");
        assert_eq!(detail["review_log"], json!(["started", "halfway"]));

        process_worker_message(&fixture.state, Msg::ClosePanel);
        assert_eq!(events.recv().await.unwrap().kind, "profile_changed");
    }

    #[tokio::test]
    async fn refresh_and_avatar_messages_emit_cache_invalidation_details() {
        let fixture = test_fixture();
        insert_pr(&fixture, 7);
        let mut events = fixture.state.events.tx.subscribe();

        process_worker_message(&fixture.state, Msg::RefreshDone(17));
        let refreshed = events.recv().await.unwrap();
        assert_eq!(refreshed.kind, "operation_status");
        assert_eq!(refreshed.status.as_deref(), Some("refresh_done"));
        assert_eq!(refreshed.open_count, Some(17));
        assert_eq!(events.recv().await.unwrap().kind, "bootstrap_changed");

        process_worker_message(
            &fixture.state,
            Msg::ConvoAvatars {
                repo: "o/r".into(),
                number: 7,
            },
        );
        let pr_changed = events.recv().await.unwrap();
        assert_eq!(pr_changed.kind, "pr_changed");
        assert_eq!(pr_changed.repo.as_deref(), Some("o/r"));
        assert_eq!(pr_changed.number, Some(7));
        assert_eq!(pr_changed.head_sha.as_deref(), Some("head-1"));
        let avatars_changed = events.recv().await.unwrap();
        assert_eq!(avatars_changed.kind, "avatars_changed");
        assert_eq!(avatars_changed.repo.as_deref(), Some("o/r"));
        assert_eq!(avatars_changed.number, Some(7));
    }

    #[tokio::test]
    async fn live_agent_and_needs_you_endpoints_use_scoped_commands() {
        let mut fixture = test_fixture();
        insert_pr(&fixture, 1);
        insert_pr(&fixture, 2);
        let (finding_id, decision_id) = insert_agent_records(&fixture, 1);
        let (other_finding, other_decision) = insert_agent_records(&fixture, 2);
        let app = router(fixture.state.clone(), None);

        let live = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/o/r/1/live",
                json!({"parts": PART_CONVO | PART_FILES, "diff": true, "heal_meta": true}),
            ))
            .await
            .unwrap();
        assert_eq!(live.status(), StatusCode::ACCEPTED);
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::FetchPrMeta { repo, number } if repo == "o/r" && number == 1
        ));
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::FetchPrLive { repo, number, parts } if repo == "o/r" && number == 1 && parts == (PART_CONVO | PART_FILES)
        ));
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::FetchDiff { repo, number } if repo == "o/r" && number == 1
        ));
        let invalid_live = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/o/r/1/live",
                json!({"parts": 8}),
            ))
            .await
            .unwrap();
        assert_eq!(invalid_live.status(), StatusCode::BAD_REQUEST);

        for (action, expected) in [
            ("initial", 0),
            ("rereview", 1),
            ("cancel", 2),
            ("acknowledge", 3),
        ] {
            let (method, suffix, body) = match action {
                "initial" | "rereview" => {
                    (Method::POST, "agent-review/runs", json!({"kind": action}))
                }
                "cancel" => (Method::DELETE, "agent-review/run", Value::Null),
                _ => (Method::POST, "agent-review/acknowledge", Value::Null),
            };
            let response = app
                .clone()
                .oneshot(authenticated(
                    &fixture,
                    method,
                    &format!("/api/v1/prs/o/r/1/{suffix}"),
                    body,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::ACCEPTED, "{action}");
            let command = fixture.cmd_rx.try_recv().unwrap();
            let actual = match &command {
                Cmd::StartAgentReview { .. } => 0,
                Cmd::RereviewAgent { .. } => 1,
                Cmd::CancelAgentRun { .. } => 2,
                Cmd::AcknowledgeAgentReview { .. } => 3,
                _ => panic!("unexpected agent command"),
            };
            assert_eq!(actual, expected);
            match command {
                Cmd::StartAgentReview { repo, number }
                | Cmd::RereviewAgent { repo, number }
                | Cmd::CancelAgentRun { repo, number }
                | Cmd::AcknowledgeAgentReview { repo, number } => {
                    assert_eq!(repo, "o/r");
                    assert_eq!(number, 1);
                }
                _ => unreachable!(),
            }
        }

        for (method, path, body) in [
            (
                Method::POST,
                format!("/api/v1/prs/o/r/1/agent-review/decisions/{other_decision}"),
                json!({"answer": "yes", "execute": true}),
            ),
            (
                Method::PATCH,
                format!("/api/v1/prs/o/r/1/agent-review/findings/{other_finding}"),
                json!({"human_status": "accepted"}),
            ),
        ] {
            let response = app
                .clone()
                .oneshot(authenticated(&fixture, method, &path, body))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert!(fixture.cmd_rx.try_recv().is_err());

        let decision = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                &format!("/api/v1/prs/o/r/1/agent-review/decisions/{decision_id}"),
                json!({"answer": "yes", "execute": false}),
            ))
            .await
            .unwrap();
        assert_eq!(decision.status(), StatusCode::ACCEPTED);
        match fixture.cmd_rx.try_recv().unwrap() {
            Cmd::AnswerAgentDecision {
                repo,
                number,
                decision_id: id,
                answer,
                execute,
                scope,
            } => {
                assert_eq!(repo, "o/r");
                assert_eq!(number, 1);
                assert_eq!(id, decision_id);
                assert_eq!(answer, "yes");
                assert!(!execute);
                assert_eq!(scope, Some(("local".into(), 1)));
            }
            _ => panic!("unexpected agent decision command"),
        }
        let finding = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::PATCH,
                &format!("/api/v1/prs/o/r/1/agent-review/findings/{finding_id}"),
                json!({"human_status": "accepted"}),
            ))
            .await
            .unwrap();
        assert_eq!(finding.status(), StatusCode::ACCEPTED);
        match fixture.cmd_rx.try_recv().unwrap() {
            Cmd::SetFindingHumanStatus {
                repo,
                number,
                finding_id: id,
                status,
                scope,
            } => {
                assert_eq!(repo, "o/r");
                assert_eq!(number, 1);
                assert_eq!(id, finding_id);
                assert_eq!(status, "accepted");
                assert_eq!(scope, Some(("local".into(), 1)));
            }
            _ => panic!("unexpected agent finding command"),
        }

        let needs_you = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/needs-you",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(needs_you.status(), StatusCode::OK);
        let rows = response_json(needs_you).await;
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .all(|row| { row["kind"] == "decision" && row["options"][0]["id"] == "yes" })
        );
    }

    #[tokio::test]
    async fn notification_detail_is_cached_by_thread_for_concurrent_clients() {
        let mut fixture = test_fixture();
        let rows = ["123", "456"]
            .into_iter()
            .map(|id| {
                json!({
                    "id": id, "repo": "o/r", "title": "notice", "kind": "PullRequest",
                    "url": "https://github.com/o/r/pull/7", "state": "open"
                })
            })
            .collect();
        process_worker_message(&fixture.state, Msg::InboxRows(rows));
        let mut events = fixture.state.events.tx.subscribe();
        let app = router(fixture.state.clone(), None);

        for expected_thread in ["123", "456"] {
            let path = format!("/api/v1/inbox/{expected_thread}/detail");
            let requested = app
                .clone()
                .oneshot(authenticated(&fixture, Method::POST, &path, Value::Null))
                .await
                .unwrap();
            assert_eq!(requested.status(), StatusCode::ACCEPTED);
            assert!(matches!(
                fixture.cmd_rx.try_recv().unwrap(),
                Cmd::FetchNotifDetail { thread_id, repo, number, kind }
                    if thread_id == expected_thread && repo == "o/r" && number == 7 && kind == "PullRequest"
            ));
            let event = events.recv().await.unwrap();
            assert_eq!(event.thread_id.as_deref(), Some(expected_thread));
            assert_eq!(event.status.as_deref(), Some("loading"));
        }

        process_worker_message(
            &fixture.state,
            Msg::NotifDetail {
                thread_id: "456".into(),
                repo: "o/r".into(),
                number: 7,
                convo: vec![crate::state::PlainConvoEntry {
                    kind: "comment".into(),
                    author: "octocat".into(),
                    time: "now".into(),
                    text: "hello".into(),
                }],
                files_json: json!([{"path": "src/lib.rs"}]).to_string(),
                diff_files: vec![crate::state::DiffFileData {
                    path: "src/lib.rs".into(),
                    lines: vec![(diffview::LineKind::Add, "+line".into(), 1)],
                    expanded: true,
                }],
            },
        );
        let event = events.recv().await.unwrap();
        assert_eq!(event.thread_id.as_deref(), Some("456"));
        assert_eq!(event.status.as_deref(), Some("ready"));

        for (thread_id, expected_status) in [("123", "loading"), ("456", "ready")] {
            let detail = app
                .clone()
                .oneshot(authenticated(
                    &fixture,
                    Method::GET,
                    &format!("/api/v1/inbox/{thread_id}/detail"),
                    Value::Null,
                ))
                .await
                .unwrap();
            let detail = response_json(detail).await;
            assert_eq!(detail["status"], expected_status);
            assert_eq!(detail["thread_id"], thread_id);
            if expected_status == "ready" {
                assert_eq!(detail["convo"][0]["text"], "hello");
                assert_eq!(detail["files"][0]["path"], "src/lib.rs");
                assert_eq!(detail["diff"][0]["lines"][0]["kind"], "add");
            }
        }

        process_worker_message(
            &fixture.state,
            Msg::NotifDetailFailed {
                thread_id: "123".into(),
                repo: "o/r".into(),
                number: 7,
                err: "fetch failed".into(),
            },
        );
        assert_eq!(
            events.recv().await.unwrap().thread_id.as_deref(),
            Some("123")
        );
        let failed = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox/123/detail",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(response_json(failed).await["status"], "failed");

        let missing = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/inbox/not-a-thread/detail",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn local_delete_tombstones_and_profile_copy_are_dedicated_operations() {
        let mut fixture = test_fixture();
        insert_pr(&fixture, 1);
        insert_pr(&fixture, 2);
        fixture
            .state
            .app
            .lock_recover()
            .cfg
            .profiles
            .push(pr_desk_rs::config::Profile {
                name: "archive".into(),
                server_url: "https://sync.example".into(),
                sync_token: "placeholder".into(),
                api_key: String::new(),
            });
        let app = router(fixture.state.clone(), None);

        let copied = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::POST,
                "/api/v1/prs/copy",
                json!({"target": "archive", "keys": [{"repo": "o/r", "number": 2}]}),
            ))
            .await
            .unwrap();
        assert_eq!(copied.status(), StatusCode::ACCEPTED);
        assert!(matches!(
            fixture.cmd_rx.try_recv().unwrap(),
            Cmd::CopyToProfile { target, keys }
                if target == "archive" && keys == vec![("o/r".into(), 2)]
        ));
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
            let db = app
                .db
                .as_ref()
                .expect("local web server requires a database");
            assert!(!db.pr_exists("o/r", 1).unwrap());
            assert_eq!(db.tombstone_count().unwrap(), 1);
        }
        let cleared = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::DELETE,
                "/api/v1/tombstones",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(response_json(cleared).await["cleared"], 1);

        fixture.state.app.lock_recover().cfg.active_profile = "archive".into();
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
                .as_ref()
                .expect("local web server requires a database")
                .pr_exists("o/r", 2)
                .unwrap()
        );
    }

    #[tokio::test]
    async fn avatar_reads_require_auth_and_reject_unsafe_names() {
        let fixture = test_fixture();
        let app = router(fixture.state.clone(), None);
        let unauthenticated = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/v1/avatars/octocat",
                String::new(),
            ))
            .await
            .unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        assert!(valid_avatar_name("octocat"));
        for invalid in ["", ".", "..", "a/b", "a\\b", "a.png", "octo_cat"] {
            assert!(!valid_avatar_name(invalid), "{invalid}");
        }
        let missing_name = "z".repeat(100);
        let missing = app
            .clone()
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                &format!("/api/v1/avatars/{missing_name}"),
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let invalid_kind = app
            .oneshot(authenticated(
                &fixture,
                Method::GET,
                "/api/v1/avatars/octocat?kind=other",
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(invalid_kind.status(), StatusCode::BAD_REQUEST);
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
            done_rx.try_recv(),
            Err(std_mpsc::TryRecvError::Empty),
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
    fn terminal_helpers_bound_replay_dimensions_and_limits() {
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
    fn failed_start_cleanup_joins_off_the_calling_thread() {
        let (release_tx, release_rx) = std_mpsc::channel();
        let server = std::thread::spawn(move || {
            release_rx.recv().unwrap();
            Ok(())
        });
        let (returned_tx, returned_rx) = std_mpsc::sync_channel(1);
        let caller = std::thread::spawn(move || {
            let cleanup = join_failed_start_in_background(server).unwrap();
            returned_tx.send(cleanup).unwrap();
        });

        let cleanup = returned_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("failed-start cleanup must not join on the caller thread");
        caller.join().unwrap();
        assert!(!cleanup.is_finished());
        release_tx.send(()).unwrap();
        cleanup.join().unwrap();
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
                .as_ref()
                .expect("local web server requires a database")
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
            server.forward(&Msg::InboxRows(vec![json!({
                "id": format!("thread-{number}"), "repo": "o/r", "kind": "PullRequest"
            })]));
            assert_eq!(events.blocking_recv().unwrap().kind, "inbox_changed");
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while !String::from_utf8_lossy(&output).contains("PR_DESK_WEB_PTY_OK") {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Ok(PtyEvent::Output(bytes))) => output.extend(bytes),
                Ok(Ok(PtyEvent::Ready)) => received_ready = true,
                Ok(Ok(_)) => {}
                Ok(Err(error)) => panic!("PTY receive failed: {error}"),
                Err(_) => break,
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
}
