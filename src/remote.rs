use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::{FutureExt, StreamExt};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message, http::HeaderValue};

use crate::state::*;
use crate::worker;
use pr_desk_rs::i18n::tr;

#[derive(Clone)]
pub struct RemoteOptions {
    pub base_url: String,
    pub token: String,
    pub proxy: String,
}

impl RemoteOptions {
    pub fn from_config(cfg: &pr_desk_rs::config::Config) -> Result<Self> {
        Ok(Self {
            base_url: pr_desk_rs::config::normalize_remote_backend_url(&cfg.remote_backend_url)?,
            token: {
                pr_desk_rs::config::validate_remote_backend_token(&cfg.remote_backend_token)?;
                cfg.remote_backend_token.clone()
            },
            proxy: cfg.proxy.clone(),
        })
    }
}

#[derive(Clone)]
struct RemoteClient {
    base: String,
    token: String,
    origin: String,
    cookie: Option<String>,
    http: reqwest::Client,
}

impl RemoteClient {
    fn new(options: RemoteOptions) -> Result<Self> {
        let base = options.base_url.trim_end_matches('/').to_string();
        let url = reqwest::Url::parse(&base).context("invalid remote backend URL")?;
        let origin = url.origin().ascii_serialization();
        let http = pr_desk_rs::http_client(&options.proxy, Duration::from_secs(30))?;
        Ok(Self {
            base,
            token: options.token,
            origin,
            cookie: None,
            http,
        })
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let mut request = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", self.token),
            )
            .header(reqwest::header::ORIGIN, &self.origin);
        if let Some(cookie) = &self.cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let message = response
            .json::<Value>()
            .await
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| status.to_string());
        anyhow::bail!("remote backend: {message}")
    }

    async fn json(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = self.send(request).await?;
        if response.status() == StatusCode::NO_CONTENT || response.content_length() == Some(0) {
            return Ok(Value::Null);
        }
        Ok(response.json().await?)
    }

    async fn get(&self, path: &str) -> Result<Value> {
        self.json(Method::GET, path, None).await
    }

    async fn command(&self, method: Method, path: &str, body: Option<Value>) -> Result<()> {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request.json(&body);
        }
        self.send(request).await.map(|_| ())
    }

    async fn login(&mut self) -> Result<()> {
        let response = self
            .send(self.request(Method::POST, "/api/v1/session"))
            .await?;
        self.cookie = response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::to_string);
        Ok(())
    }

    async fn events(
        &self,
    ) -> Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let mut base = self.base.clone();
        if base.starts_with("https://") {
            base.replace_range(..8, "wss://");
        } else if base.starts_with("http://") {
            base.replace_range(..7, "ws://");
        } else {
            anyhow::bail!("remote backend URL must use HTTP(S)");
        }
        let mut request = format!("{base}/api/v1/events").into_client_request()?;
        let headers = request.headers_mut();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", self.token))?,
        );
        headers.insert(
            reqwest::header::ORIGIN,
            HeaderValue::from_str(&self.origin)?,
        );
        if let Some(cookie) = &self.cookie {
            headers.insert(reqwest::header::COOKIE, HeaderValue::from_str(cookie)?);
        }
        let (socket, _) = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(request),
        )
        .await??;
        Ok(socket)
    }
}

struct Runtime {
    app: Arc<Mutex<App>>,
    tx: mpsc::Sender<Msg>,
    client: RemoteClient,
    pending: VecDeque<Cmd>,
    generation: u64,
    last_sequence: u64,
    panel_heads: HashMap<(String, i64), String>,
    diff_heads: HashMap<(String, i64), String>,
    avatar_inflight: Arc<Mutex<HashSet<(String, String)>>>,
    update_check_inflight: Arc<AtomicBool>,
    update_preparation_inflight: Arc<AtomicBool>,
}

#[derive(Default)]
struct EventBatch {
    resync: bool,
    close_panel: bool,
    bootstrap: bool,
    rows: bool,
    inbox: bool,
    needs_you: bool,
    panels: HashMap<(String, i64), Option<String>>,
    diffs: HashMap<(String, i64), Option<String>>,
    avatars: HashSet<(String, i64)>,
    notifications: HashSet<String>,
}

pub(crate) fn spawn(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
    options: RemoteOptions,
    target_id: u64,
) -> Result<(UnboundedSender<Cmd>, std::thread::JoinHandle<()>)> {
    spawn_inner(app, msg_tx, ctx, options, target_id, false)
}

pub(crate) fn spawn_candidate(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
    options: RemoteOptions,
    target_id: u64,
) -> Result<(UnboundedSender<Cmd>, std::thread::JoinHandle<()>)> {
    spawn_inner(app, msg_tx, ctx, options, target_id, true)
}

fn spawn_inner(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    _ctx: egui::Context,
    options: RemoteOptions,
    _target_id: u64,
    wait_for_ready: bool,
) -> Result<(UnboundedSender<Cmd>, std::thread::JoinHandle<()>)> {
    let client = RemoteClient::new(options)?;
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let join = std::thread::spawn(move || {
        let result = tokio::runtime::Runtime::new()
            .context("create remote Tokio runtime")
            .and_then(|runtime| {
                runtime.block_on(run(
                    app,
                    cmd_rx,
                    msg_tx,
                    client,
                    ready_tx.clone(),
                    wait_for_ready,
                ))
            });
        if let Err(error) = result {
            let _ = ready_tx.send(Err(format!("{error:#}")));
        }
    });
    if !wait_for_ready {
        return Ok((cmd_tx, join));
    }
    match ready_rx.recv() {
        Ok(Ok(())) => Ok((cmd_tx, join)),
        Ok(Err(error)) => {
            let _ = join.join();
            Err(anyhow::anyhow!(error))
        }
        Err(error) => {
            let _ = join.join();
            Err(anyhow::anyhow!("remote backend startup ended: {error}"))
        }
    }
}

async fn wait_for_operation<T>(
    operation: impl std::future::Future<Output = T>,
    rx: &mut UnboundedReceiver<Cmd>,
    pending: &mut VecDeque<Cmd>,
) -> Option<T> {
    tokio::pin!(operation);
    loop {
        tokio::select! {
            biased;
            command = rx.recv() => {
                match command {
                    Some(Cmd::Shutdown) | None => return None,
                    Some(command) => pending.push_back(command),
                }
            }
            output = &mut operation => return Some(output),
        }
    }
}

async fn run(
    app: Arc<Mutex<App>>,
    mut rx: UnboundedReceiver<Cmd>,
    tx: mpsc::Sender<Msg>,
    client: RemoteClient,
    ready: mpsc::SyncSender<Result<(), String>>,
    stop_after_initial_failure: bool,
) -> Result<()> {
    let mut runtime = Runtime {
        app,
        tx,
        client,
        pending: VecDeque::new(),
        generation: 0,
        last_sequence: 0,
        panel_heads: HashMap::new(),
        diff_heads: HashMap::new(),
        avatar_inflight: Arc::new(Mutex::new(HashSet::new())),
        update_check_inflight: Arc::new(AtomicBool::new(false)),
        update_preparation_inflight: Arc::new(AtomicBool::new(false)),
    };
    let mut ready = Some(ready);
    let mut delay = Duration::from_secs(1);
    loop {
        runtime.app.lock_recover().remote_connected = false;
        let mut client = runtime.client.clone();
        let connection = async {
            client.login().await.context("remote session login")?;
            let socket = client.events().await?;
            Ok::<_, anyhow::Error>((client, socket))
        };
        let Some(connection) = wait_for_operation(connection, &mut rx, &mut runtime.pending).await
        else {
            return Ok(());
        };
        match connection {
            Ok((client, mut socket)) => {
                runtime.client = client;
                runtime.last_sequence = 0;
                runtime.generation = {
                    let mut app = runtime.app.lock_recover();
                    app.profile_generation = app.profile_generation.wrapping_add(1).max(1);
                    app.profile_generation
                };
                let mut pending = std::mem::take(&mut runtime.pending);
                let resync = wait_for_operation(runtime.resync(), &mut rx, &mut pending).await;
                runtime.pending = pending;
                let Some(resync) = resync else {
                    return Ok(());
                };
                if let Err(error) = resync {
                    let initial = ready.take();
                    if let Some(ready) = initial.as_ref() {
                        let _ =
                            ready.send(Err(format!("remote initial snapshot failed: {error:#}")));
                    }
                    if stop_after_initial_failure && initial.is_some() {
                        return Ok(());
                    }
                    runtime.status(format!("Remote resync failed: {error:#}"));
                } else {
                    runtime.app.lock_recover().remote_connected = true;
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Ok(()));
                    }
                    delay = Duration::from_secs(1);
                    runtime.status("Remote backend connected".into());
                    if runtime.event_loop(&mut socket, &mut rx).await? {
                        return Ok(());
                    }
                    runtime.status("Remote events disconnected; reconnecting".into());
                }
            }
            Err(error) => {
                let initial = ready.take();
                if let Some(ready) = initial.as_ref() {
                    let _ = ready.send(Err(format!("remote events connection failed: {error:#}")));
                }
                if stop_after_initial_failure && initial.is_some() {
                    return Ok(());
                }
                runtime.status(format!("Remote events reconnect failed: {error:#}"));
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            command = rx.recv() => {
                match command {
                    Some(Cmd::Shutdown) | None => return Ok(()),
                    Some(command) => runtime.pending.push_back(command),
                }
            }
        }
        delay = (delay * 2).min(Duration::from_secs(15));
    }
}

type EventsSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Runtime {
    fn status(&self, text: String) {
        worker::send(&self.tx, Msg::Status(text));
    }

    fn selected(&self, repo: &str, number: i64) -> bool {
        self.app
            .lock_recover()
            .selected
            .as_ref()
            .is_some_and(|key| key.0 == repo && key.1 == number)
    }

    fn bump_profile_generation(&mut self, profile: String) {
        {
            let mut app = self.app.lock_recover();
            app.profile_generation = app.profile_generation.wrapping_add(1).max(1);
            self.generation = app.profile_generation;
            app.generation_profile = profile.clone();
            app.cfg.active_profile = profile;
            app.rows.clear();
            app.flat.clear();
            app.view_visible.clear();
            app.total = 0;
            app.selected = None;
            app.selection.clear();
            app.anchor = None;
            app.needs_you.clear();
            app.needs_you_loading = false;
            app.inbox.clear();
            app.inbox_view.clear();
            app.inbox_detail = None;
            app.inbox_fetching = false;
            app.inbox_loading_more = false;
            app.inbox_fetch_again = false;
            app.gh_refreshing = false;
            app.sync_inflight = false;
            app.assigned_sync_inflight = false;
            app.remote_avatars.clear();
        }
        self.panel_heads.clear();
        self.diff_heads.clear();
        self.avatar_inflight.lock_recover().clear();
        worker::send(&self.tx, Msg::Rows(Vec::new()));
        worker::send(&self.tx, Msg::InboxRows(Vec::new()));
        worker::send(&self.tx, Msg::InboxLoading(false));
        worker::send(&self.tx, Msg::NeedsYouLoaded(Vec::new()));
        worker::send(&self.tx, Msg::StatusBarRefresh);
    }

    fn command_failed(&self, notification: Option<(String, String, i64)>, error: anyhow::Error) {
        let message = format!("Remote command failed: {error:#}");
        {
            let mut app = self.app.lock_recover();
            app.gh_refreshing = false;
            app.sync_inflight = false;
            app.assigned_sync_inflight = false;
            app.inbox_fetching = false;
            app.inbox_loading_more = false;
            app.inbox_fetch_again = false;
            app.needs_you_loading = false;
        }
        worker::send(&self.tx, Msg::InboxLoading(false));
        worker::send(&self.tx, Msg::StatusBarRefresh);
        if let Some((thread_id, repo, number)) = notification {
            worker::send(
                &self.tx,
                Msg::NotifDetailFailed {
                    thread_id,
                    repo,
                    number,
                    err: message.clone(),
                },
            );
        }
        self.status(message);
    }

    async fn event_loop(
        &mut self,
        socket: &mut EventsSocket,
        rx: &mut UnboundedReceiver<Cmd>,
    ) -> Result<bool> {
        loop {
            while let Some(command) = self.pending.pop_front() {
                if matches!(command, Cmd::Shutdown) {
                    return Ok(true);
                }
                let notification = match &command {
                    Cmd::FetchNotifDetail {
                        thread_id,
                        repo,
                        number,
                        ..
                    } => Some((thread_id.clone(), repo.clone(), *number)),
                    _ => None,
                };
                let mut pending = std::mem::take(&mut self.pending);
                let result = wait_for_operation(self.execute(command), rx, &mut pending).await;
                self.pending = pending;
                let Some(result) = result else {
                    return Ok(true);
                };
                if let Err(error) = result {
                    self.command_failed(notification, error);
                }
            }
            tokio::select! {
                command = rx.recv() => {
                    match command {
                        Some(Cmd::Shutdown) | None => return Ok(true),
                        Some(command) => self.pending.push_back(command),
                    }
                }
                event = socket.next() => {
                    match event {
                        Some(Ok(Message::Text(text))) => {
                            let mut events = Vec::new();
                            match serde_json::from_str::<Value>(&text) {
                                Ok(event) => events.push(event),
                                Err(error) => tracing::warn!("invalid remote event: {error}"),
                            }
                            let mut disconnected = false;
                            for _ in 0..64 {
                                match socket.next().now_or_never() {
                                    Some(Some(Ok(Message::Text(text)))) => {
                                        match serde_json::from_str::<Value>(&text) {
                                            Ok(event) => events.push(event),
                                            Err(error) => tracing::warn!("invalid remote event: {error}"),
                                        }
                                    }
                                    Some(Some(Ok(Message::Close(_)))) | Some(None) | Some(Some(Err(_))) => {
                                        disconnected = true;
                                        break;
                                    }
                                    Some(Some(Ok(_))) => {}
                                    None => break,
                                }
                            }
                            if !events.is_empty() {
                                let mut pending = std::mem::take(&mut self.pending);
                                let result = wait_for_operation(self.events(events), rx, &mut pending).await;
                                self.pending = pending;
                                let Some(result) = result else {
                                    return Ok(true);
                                };
                                if let Err(error) = result {
                                    self.status(format!("Remote event refresh failed: {error:#}"));
                                    return Ok(false);
                                }
                            }
                            if disconnected {
                                return Ok(false);
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return Ok(false),
                        Some(Ok(_)) => {}
                    }
                }
            }
        }
    }

    async fn resync(&mut self) -> Result<()> {
        self.load_bootstrap().await?;
        self.load_rows().await?;
        self.load_inbox().await?;
        self.load_needs_you().await?;
        Ok(())
    }

    async fn load_bootstrap(&mut self) -> Result<()> {
        let value = self.client.get("/api/v1/bootstrap").await?;
        let protocol_version = value["protocol_version"]
            .as_u64()
            .context("remote bootstrap is missing protocol_version")?;
        anyhow::ensure!(
            protocol_version == 1,
            "unsupported remote protocol version {protocol_version}; expected 1"
        );
        let names = value["profiles"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|name| name.as_str().map(str::to_string))
            .collect::<Vec<_>>();
        let active = value["active_profile"]
            .as_str()
            .unwrap_or("local")
            .to_string();
        let profile_changed = self.app.lock_recover().cfg.active_profile != active;
        if profile_changed {
            self.bump_profile_generation(active.clone());
        }
        {
            let mut app = self.app.lock_recover();
            app.total = value["total"].as_u64().unwrap_or(0) as usize;
            app.tombstone_count = value["tombstone_count"].as_u64().unwrap_or(0) as usize;
            app.gh_refreshing = value["gh_refreshing"].as_bool().unwrap_or(false);
            app.sync_inflight = value["sync_inflight"].as_bool().unwrap_or(false);
            app.assigned_sync_inflight = value["assigned_sync_inflight"].as_bool().unwrap_or(false);
            app.remote_kimi_enabled = value["kimi_enabled"].as_bool().unwrap_or(false);
            app.remote_github_configured = value["github_configured"].as_bool().unwrap_or(false);
            *app.rate_limit.lock_recover() = value["rate_limit"].as_u64();
        }
        worker::send(&self.tx, Msg::Profiles { names, active });
        worker::send(&self.tx, Msg::StatusBarRefresh);
        Ok(())
    }

    async fn load_rows(&mut self) -> Result<()> {
        let rows = self.client.get("/api/v1/prs").await?;
        let rows = rows.as_array().cloned().unwrap_or_default();
        let generation = self.generation;
        let profile = self.app.lock_recover().cfg.active_profile.clone();
        worker::send(&self.tx, Msg::Rows(rows.clone()));
        self.prefetch_avatars(rows, generation, profile);
        Ok(())
    }

    async fn load_inbox(&mut self) -> Result<()> {
        let value = self.client.get("/api/v1/inbox").await?;
        {
            let mut app = self.app.lock_recover();
            app.inbox_has_more = value["has_more"].as_bool().unwrap_or(false);
            app.inbox_page = value["page"].as_u64().unwrap_or(1) as u32;
            app.inbox_fetching = value["loading"].as_bool().unwrap_or(false);
            app.inbox_all = value["all"].as_bool().unwrap_or(app.inbox_all);
        }
        worker::send(
            &self.tx,
            Msg::InboxRows(value["rows"].as_array().cloned().unwrap_or_default()),
        );
        worker::send(
            &self.tx,
            Msg::InboxLoading(value["loading"].as_bool().unwrap_or(false)),
        );
        Ok(())
    }

    async fn load_needs_you(&mut self) -> Result<()> {
        let value = self.client.get("/api/v1/needs-you").await?;
        let rows = value
            .as_array()
            .into_iter()
            .flatten()
            .map(needs_you_row)
            .collect();
        worker::send(&self.tx, Msg::NeedsYouLoaded(rows));
        Ok(())
    }

    async fn event(&mut self, event: Value) -> Result<()> {
        self.events(vec![event]).await
    }

    async fn events(&mut self, events: Vec<Value>) -> Result<()> {
        let previous_sequence = self.last_sequence;
        let mut batch = EventBatch::default();
        for event in events {
            self.merge_event(&mut batch, event);
        }
        let result = self.apply_event_batch(batch).await;
        if result.is_err() {
            self.last_sequence = previous_sequence;
        }
        result
    }

    async fn apply_event_batch(&mut self, mut batch: EventBatch) -> Result<()> {
        if batch.close_panel {
            self.panel_heads.clear();
            self.diff_heads.clear();
            worker::send(&self.tx, Msg::ClosePanel);
        }
        if batch.resync {
            return self.resync().await;
        }
        if batch.bootstrap {
            self.load_bootstrap().await?;
        }
        if batch.rows {
            self.load_rows().await?;
        }
        if batch.inbox {
            self.load_inbox().await?;
        }
        if batch.needs_you {
            self.load_needs_you().await?;
        }
        for thread in batch.notifications {
            self.load_notification(&thread).await?;
        }
        let selected = { self.app.lock_recover().selected.clone() };
        if let Some((repo, number)) = selected {
            let key = (repo.clone(), number);
            if batch.panels.contains_key(&key) {
                self.load_panel(&repo, number, true).await?;
                batch.diffs.remove(&key);
                batch.avatars.remove(&key);
            }
            if let Some(head) = batch.diffs.remove(&key) {
                self.load_diff_event(&repo, number, head).await?;
            }
            if batch.avatars.remove(&key) {
                self.load_panel_avatars(&repo, number).await?;
            }
        }
        Ok(())
    }

    fn merge_event(&mut self, batch: &mut EventBatch, event: Value) {
        let sequence = event["seq"].as_u64().unwrap_or(0);
        if sequence != 0 {
            if sequence <= self.last_sequence {
                return;
            }
            if self.last_sequence != 0 && sequence > self.last_sequence + 1 {
                batch.resync = true;
            }
            self.last_sequence = sequence;
        }
        let kind = event["type"]
            .as_str()
            .or_else(|| event["kind"].as_str())
            .unwrap_or("");
        match kind {
            "resync" => batch.resync = true,
            "profile_changed" => {
                batch.resync = true;
                batch.close_panel = true;
            }
            "bootstrap_changed" => batch.bootstrap = true,
            "rows_changed" => batch.rows = true,
            "inbox_changed" => batch.inbox = true,
            "needs_you_changed" => batch.needs_you = true,
            "pr_changed" => {
                batch.rows = true;
                batch.needs_you = true;
                if let (Some(repo), Some(number)) =
                    (event["repo"].as_str(), event["number"].as_i64())
                {
                    batch.panels.insert(
                        (repo.into(), number),
                        event["head_sha"].as_str().map(str::to_string),
                    );
                }
            }
            "diff_changed" => {
                if let (Some(repo), Some(number)) =
                    (event["repo"].as_str(), event["number"].as_i64())
                {
                    batch.diffs.insert(
                        (repo.into(), number),
                        event["head_sha"].as_str().map(str::to_string),
                    );
                }
            }
            "avatars_changed" => {
                if let (Some(repo), Some(number)) =
                    (event["repo"].as_str(), event["number"].as_i64())
                {
                    batch.avatars.insert((repo.into(), number));
                }
            }
            "review_progress" => {
                if let (Some(repo), Some(number)) =
                    (event["repo"].as_str(), event["number"].as_i64())
                {
                    worker::send(
                        &self.tx,
                        Msg::ReviewProgress {
                            repo: repo.into(),
                            number,
                            text: event["text"].as_str().unwrap_or("").into(),
                            log: event["log"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default()
                                .iter()
                                .filter_map(|line| line.as_str().map(str::to_string))
                                .collect(),
                        },
                    );
                }
            }
            "review_done" | "review_failed" => {
                if let (Some(repo), Some(number)) =
                    (event["repo"].as_str(), event["number"].as_i64())
                {
                    if kind == "review_done" {
                        worker::send(
                            &self.tx,
                            Msg::ReviewDone {
                                repo: repo.into(),
                                number,
                            },
                        );
                    } else {
                        worker::send(
                            &self.tx,
                            Msg::ReviewFailed {
                                repo: repo.into(),
                                number,
                                err: event["text"]
                                    .as_str()
                                    .unwrap_or("remote review failed")
                                    .into(),
                            },
                        );
                    }
                    batch.rows = true;
                }
            }
            "operation_status" => {
                let status = event["status"].as_str().unwrap_or("");
                match status {
                    "refresh_done" => worker::send(
                        &self.tx,
                        Msg::RefreshDone(event["open_count"].as_u64().unwrap_or(0) as usize),
                    ),
                    "sync_done" => worker::send(&self.tx, Msg::SyncFinished),
                    "message" => {
                        self.status(event["text"].as_str().unwrap_or("").into());
                        return;
                    }
                    _ => {}
                }
                batch.bootstrap = true;
            }
            "notif_detail_changed" if event["status"].as_str() != Some("loading") => {
                if let Some(thread) = event["thread_id"].as_str() {
                    batch.notifications.insert(thread.into());
                }
            }
            _ => {}
        }
    }

    async fn execute(&mut self, command: Cmd) -> Result<()> {
        match command {
            Cmd::CheckForUpdate { automatic } => self.check_update(automatic),
            Cmd::PrepareUpdate { update } => self.prepare_update(update),
            Cmd::CopyLinks(text) => self.copy_text(text, true)?,
            Cmd::CopyReview => self.copy_review().await?,
            Cmd::RefreshGithub => {
                self.client
                    .command(Method::POST, "/api/v1/refresh", None)
                    .await?
            }
            Cmd::Sync => {
                self.client
                    .command(Method::POST, "/api/v1/sync", None)
                    .await?
            }
            Cmd::SyncAssigned => {
                self.client
                    .command(Method::POST, "/api/v1/sync-assigned", None)
                    .await?
            }
            Cmd::FetchInbox | Cmd::FetchInboxMore => {
                let more = matches!(command, Cmd::FetchInboxMore);
                let all = self.app.lock_recover().inbox_all;
                self.client
                    .command(
                        Method::POST,
                        "/api/v1/inbox/refresh",
                        Some(json!({"all": all, "more": more})),
                    )
                    .await?;
            }
            Cmd::MarkNotifRead(thread) => {
                self.client
                    .command(
                        Method::POST,
                        &format!("/api/v1/inbox/{}/read", path_segment(&thread)),
                        None,
                    )
                    .await?
            }
            Cmd::MarkAllNotifsRead => {
                self.client
                    .command(Method::POST, "/api/v1/inbox/read-all", None)
                    .await?
            }
            Cmd::AddNotifReview { url, .. } => {
                self.client
                    .command(
                        Method::POST,
                        "/api/v1/prs/import",
                        Some(json!({"url": url})),
                    )
                    .await?
            }
            Cmd::FetchNotifDetail { thread_id, .. } => {
                self.client
                    .command(
                        Method::POST,
                        &format!("/api/v1/inbox/{}/detail", path_segment(&thread_id)),
                        None,
                    )
                    .await?;
                self.load_notification(&thread_id).await?;
            }
            Cmd::OpenDrawer {
                repo,
                number,
                refetch,
            } => {
                if refetch {
                    self.client
                        .command(
                            Method::POST,
                            &pr_path(&repo, number, "live"),
                            Some(json!({"parts": PART_CHECKS, "heal_meta": true})),
                        )
                        .await?;
                }
                self.load_panel(&repo, number, true).await?;
            }
            Cmd::FetchPrLive {
                repo,
                number,
                parts,
            } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(&repo, number, "live"),
                        Some(json!({"parts": parts})),
                    )
                    .await?;
                self.load_panel(&repo, number, true).await?;
            }
            Cmd::FetchPrMeta { repo, number } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(&repo, number, "live"),
                        Some(json!({"parts": 0, "heal_meta": true})),
                    )
                    .await?;
            }
            Cmd::FetchDiff { repo, number } => self.load_diff(&repo, number).await?,
            Cmd::UpdatePrs { keys, fields } => self.update_prs(keys, fields).await?,
            Cmd::DeletePrs { keys } => self.delete_prs(keys).await?,
            Cmd::ClearTombstones => {
                self.client
                    .command(Method::DELETE, "/api/v1/tombstones", None)
                    .await?;
                self.load_bootstrap().await?;
            }
            Cmd::CopyToProfile { target, keys } => self.copy_to_profile(target, keys).await?,
            Cmd::SwitchProfile(name) => {
                let previous = self.app.lock_recover().cfg.active_profile.clone();
                self.bump_profile_generation(name.clone());
                worker::send(&self.tx, Msg::ClosePanel);
                if let Err(error) = self
                    .client
                    .command(Method::POST, "/api/v1/profile", Some(json!({"name": name})))
                    .await
                {
                    self.bump_profile_generation(previous);
                    worker::send(&self.tx, Msg::ClosePanel);
                    return match self.resync().await {
                        Ok(()) => Err(error.context(format!(
                            "failed to switch remote profile to {name}"
                        ))),
                        Err(recovery_error) => Err(error.context(format!(
                            "failed to switch remote profile to {name}; restoring the previous profile snapshot also failed: {recovery_error:#}"
                        ))),
                    };
                }
                self.resync().await?;
            }
            Cmd::RunReview { repo, number } => {
                self.client
                    .command(Method::POST, &pr_path(&repo, number, "review"), None)
                    .await?
            }
            Cmd::StartAgentReview { repo, number } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(&repo, number, "agent-review/runs"),
                        Some(json!({"kind": "initial"})),
                    )
                    .await?;
            }
            Cmd::RereviewAgent { repo, number } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(&repo, number, "agent-review/runs"),
                        Some(json!({"kind": "rereview"})),
                    )
                    .await?;
            }
            Cmd::CancelAgentRun { repo, number } => {
                self.client
                    .command(
                        Method::DELETE,
                        &pr_path(&repo, number, "agent-review/run"),
                        None,
                    )
                    .await?;
            }
            Cmd::AcknowledgeAgentReview { repo, number } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(&repo, number, "agent-review/acknowledge"),
                        None,
                    )
                    .await?
            }
            Cmd::AnswerAgentDecision {
                repo,
                number,
                decision_id,
                answer,
                execute,
                ..
            } => {
                self.client
                    .command(
                        Method::POST,
                        &pr_path(
                            &repo,
                            number,
                            &format!("agent-review/decisions/{decision_id}"),
                        ),
                        Some(json!({"answer": answer, "execute": execute})),
                    )
                    .await?
            }
            Cmd::SetFindingHumanStatus {
                repo,
                number,
                finding_id,
                status,
                ..
            } => {
                self.client
                    .command(
                        Method::PATCH,
                        &pr_path(
                            &repo,
                            number,
                            &format!("agent-review/findings/{finding_id}"),
                        ),
                        Some(json!({"human_status": status})),
                    )
                    .await?
            }
            Cmd::LoadNeedsYou => self.load_needs_you().await?,
            Cmd::AgentRunSettled { .. }
            | Cmd::QueueAutoReviews { .. }
            | Cmd::AutoReviewSettled { .. }
            | Cmd::ReviewSlotReleased => {}
            Cmd::Shutdown => {}
            Cmd::PrepareKimiContext { key, attempt_id } => worker::send(
                &self.tx,
                Msg::KimiContextFailed {
                    key,
                    attempt_id,
                    error: "Kimi PTY is unavailable with a remote GUI backend".into(),
                },
            ),
            Cmd::ExportDatabase { .. } => worker::send(
                &self.tx,
                Msg::DatabaseExportFinished(Err(
                    "database export is unavailable with a remote GUI backend".into(),
                )),
            ),
            Cmd::ImportDatabase { .. } => worker::send(
                &self.tx,
                Msg::DatabaseImportFinished(Err(
                    "database import is unavailable with a remote GUI backend".into(),
                )),
            ),
            Cmd::LoadReviewPrompt => {
                worker::send(&self.tx, Msg::ReviewPromptLoaded(String::new()));
                anyhow::bail!("local review prompt is unavailable with a remote GUI backend")
            }
            Cmd::FetchModels { .. } => worker::send(
                &self.tx,
                Msg::DialogMsg(
                    "local model discovery is unavailable with a remote GUI backend".into(),
                ),
            ),
            Cmd::ReloadConfig => {
                anyhow::bail!("local worker configuration is unavailable with a remote GUI backend")
            }
        }
        Ok(())
    }

    async fn update_prs(
        &mut self,
        keys: Vec<(String, i64)>,
        fields: Vec<(String, Value)>,
    ) -> Result<()> {
        let changes = remote_pr_changes(fields);
        for chunk in keys.chunks(100) {
            if let Err(error) = self
                .client
                .command(
                    Method::PATCH,
                    "/api/v1/prs",
                    Some(json!({"keys": keys_json(chunk), "changes": &changes})),
                )
                .await
            {
                return Err(self.batch_failed(error).await);
            }
        }
        self.load_rows().await
    }

    async fn delete_prs(&mut self, keys: Vec<(String, i64)>) -> Result<()> {
        for chunk in keys.chunks(100) {
            if let Err(error) = self
                .client
                .command(
                    Method::DELETE,
                    "/api/v1/prs",
                    Some(json!({"keys": keys_json(chunk)})),
                )
                .await
            {
                return Err(self.batch_failed(error).await);
            }
        }
        self.load_bootstrap().await?;
        self.load_rows().await
    }

    async fn copy_to_profile(&mut self, target: String, keys: Vec<(String, i64)>) -> Result<()> {
        for chunk in keys.chunks(100) {
            if let Err(error) = self
                .client
                .command(
                    Method::POST,
                    "/api/v1/prs/copy",
                    Some(json!({"target": &target, "keys": keys_json(chunk)})),
                )
                .await
            {
                return Err(self.batch_failed(error).await);
            }
        }
        Ok(())
    }

    async fn batch_failed(&mut self, error: anyhow::Error) -> anyhow::Error {
        match self.resync().await {
            Ok(()) => error,
            Err(snapshot_error) => error.context(format!(
                "authoritative snapshot refresh also failed after remote batch error: {snapshot_error:#}"
            )),
        }
    }

    async fn load_panel(&mut self, repo: &str, number: i64, load_diff: bool) -> Result<()> {
        let detail = self.client.get(&pr_path(repo, number, "")).await?;
        if !self.selected(repo, number) {
            return Ok(());
        }
        let head = detail["head_sha"].as_str().unwrap_or("").to_string();
        let key = (repo.to_string(), number);
        let head_changed = self.panel_heads.get(&key).is_some_and(|old| old != &head);
        if head_changed {
            self.diff_heads.remove(&key);
        }
        self.panel_heads.insert(key, head);
        let panel = panel_data(&detail)?;
        worker::send(&self.tx, Msg::Panel(Box::new(panel)));
        if head_changed {
            worker::send(&self.tx, Msg::StatusBarRefresh);
        }
        if load_diff && detail["has_diff"].as_bool().unwrap_or(false) {
            self.load_diff_detail(repo, number, &detail, false).await?;
        }
        self.prefetch_avatars(
            detail["convo"].as_array().cloned().unwrap_or_default(),
            self.generation,
            self.app.lock_recover().cfg.active_profile.clone(),
        );
        Ok(())
    }

    async fn load_panel_avatars(&mut self, repo: &str, number: i64) -> Result<()> {
        if !self.selected(repo, number) {
            return Ok(());
        }
        let detail = self.client.get(&pr_path(repo, number, "")).await?;
        if !self.selected(repo, number) {
            return Ok(());
        }
        self.prefetch_avatars(
            detail["convo"].as_array().cloned().unwrap_or_default(),
            self.generation,
            self.app.lock_recover().cfg.active_profile.clone(),
        );
        Ok(())
    }

    fn diff_head_accepted(&self, repo: &str, number: i64, head_sha: &str) -> bool {
        let key = (repo.to_string(), number);
        if self.panel_heads.get(&key).map(String::as_str) != Some(head_sha) {
            return false;
        }
        let app = self.app.lock_recover();
        let row_head = app
            .rows
            .iter()
            .find(|row| {
                row["repo"].as_str() == Some(repo) && row["number"].as_i64() == Some(number)
            })
            .and_then(|row| row["head_sha"].as_str());
        app.selected
            .as_ref()
            .is_some_and(|(selected_repo, selected_number)| {
                selected_repo == repo && *selected_number == number
            })
            && head_matches(row_head, head_sha)
    }

    async fn load_diff_event(
        &mut self,
        repo: &str,
        number: i64,
        event_head: Option<String>,
    ) -> Result<()> {
        if !self.selected(repo, number) {
            return Ok(());
        }
        let key = (repo.to_string(), number);
        if event_head.as_ref().is_some_and(|head| {
            !head.is_empty()
                && self
                    .diff_heads
                    .get(&key)
                    .is_some_and(|cached| cached == head)
                && self.diff_head_accepted(repo, number, head)
        }) {
            return Ok(());
        }
        let detail = self.client.get(&pr_path(repo, number, "")).await?;
        self.load_diff_detail(repo, number, &detail, false).await
    }

    async fn load_diff(&mut self, repo: &str, number: i64) -> Result<()> {
        let detail = self.client.get(&pr_path(repo, number, "")).await?;
        self.load_diff_detail(repo, number, &detail, true).await
    }

    async fn load_diff_detail(
        &mut self,
        repo: &str,
        number: i64,
        detail: &Value,
        force: bool,
    ) -> Result<()> {
        if !detail["has_diff"].as_bool().unwrap_or(false) {
            self.client
                .command(
                    Method::POST,
                    &pr_path(repo, number, "live"),
                    Some(json!({"parts": 0, "diff": true})),
                )
                .await?;
            return Ok(());
        }
        let head_sha = detail["head_sha"].as_str().unwrap_or("").to_string();
        let key = (repo.to_string(), number);
        if !force
            && !head_sha.is_empty()
            && self
                .diff_heads
                .get(&key)
                .is_some_and(|cached| cached == &head_sha)
            && self.diff_head_accepted(repo, number, &head_sha)
        {
            return Ok(());
        }
        let file_count = detail["files"].as_array().map_or(0, Vec::len);
        let generation = self.generation;
        let mut files = Vec::new();
        for index in 0..file_count {
            let mut offset = 0;
            let mut lines = Vec::new();
            let path = loop {
                let page = self
                    .client
                    .get(&format!(
                        "{}/diff/{index}?offset={offset}&limit=1000",
                        pr_path(repo, number, "")
                    ))
                    .await?;
                if page["head_sha"].as_str().unwrap_or("") != head_sha {
                    anyhow::bail!("diff head changed while paging; discarding remote response");
                }
                let path = page["path"].as_str().unwrap_or("").to_string();
                let count = page["lines"].as_array().map_or(0, Vec::len);
                lines.extend(
                    page["lines"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(diff_line),
                );
                offset += count;
                let total = page["total"].as_u64().unwrap_or(offset as u64) as usize;
                if count == 0 || offset >= total {
                    break path;
                }
            };
            files.push(DiffFileData {
                path,
                lines,
                expanded: index < 3,
            });
        }
        if generation == self.generation && self.selected(repo, number) {
            if self.diff_head_accepted(repo, number, &head_sha) {
                self.diff_heads.insert(key, head_sha.clone());
            }
            worker::send(
                &self.tx,
                Msg::DiffParsed {
                    repo: repo.into(),
                    number,
                    head_sha,
                    files,
                },
            );
        }
        Ok(())
    }

    async fn load_notification(&mut self, thread: &str) -> Result<()> {
        let detail = self
            .client
            .get(&format!("/api/v1/inbox/{}/detail", path_segment(thread)))
            .await?;
        let repo = detail["repo"].as_str().unwrap_or("").to_string();
        let number = detail["number"].as_i64().unwrap_or(0);
        match detail["status"].as_str().unwrap_or("") {
            "ready" => worker::send(
                &self.tx,
                Msg::NotifDetail {
                    thread_id: thread.to_string(),
                    repo,
                    number,
                    convo: plain_convo(detail["convo"].as_array().cloned().unwrap_or_default()),
                    files_json: serde_json::to_string(&detail["files"])
                        .unwrap_or_else(|_| "[]".into()),
                    diff_files: detail["diff"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(diff_file)
                        .collect(),
                },
            ),
            "failed" => worker::send(
                &self.tx,
                Msg::NotifDetailFailed {
                    thread_id: thread.to_string(),
                    repo,
                    number,
                    err: detail["error"]
                        .as_str()
                        .unwrap_or("notification detail failed")
                        .into(),
                },
            ),
            _ => {}
        }
        Ok(())
    }

    async fn copy_review(&self) -> Result<()> {
        let (repo, number) = self
            .app
            .lock_recover()
            .selected
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no pull request selected"))?;
        let detail = self.client.get(&pr_path(&repo, number, "")).await?;
        let review = &detail["review_raw"];
        if review.is_null() {
            anyhow::bail!("no review is available for this pull request");
        }
        let lang = self.app.lock_recover().cfg.language.clone();
        self.copy_text(build_review_markdown(&repo, number, review, &lang), false)
    }

    fn copy_text(&self, text: String, links: bool) -> Result<()> {
        let lang = self.app.lock_recover().cfg.language.clone();
        let count = text.lines().count();
        arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text))?;
        self.status(if links {
            pr_desk_rs::i18n::trf(&lang, "links_copied", &[&count.to_string()])
        } else {
            tr(&lang, "review_copied").into()
        });
        Ok(())
    }

    fn check_update(&self, automatic: bool) {
        if self.update_check_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        let (proxy, token) = {
            let app = self.app.lock_recover();
            (app.cfg.proxy.clone(), app.cfg.token())
        };
        let inflight = self.update_check_inflight.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let client = pr_desk_rs::update::UpdateClient::new(&proxy, token.as_deref())?;
                if automatic {
                    client.check_automatic().await
                } else {
                    client.check_manual().await.map(Some)
                }
            }
            .await
            .map_err(|error: anyhow::Error| error.to_string());
            inflight.store(false, Ordering::Release);
            worker::send(&tx, Msg::UpdateCheckFinished { automatic, result });
        });
    }

    fn prepare_update(&self, update: pr_desk_rs::update::AvailableUpdate) {
        if self
            .update_preparation_inflight
            .swap(true, Ordering::AcqRel)
        {
            return;
        }
        let (proxy, token) = {
            let app = self.app.lock_recover();
            (app.cfg.proxy.clone(), app.cfg.token())
        };
        let inflight = self.update_preparation_inflight.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let client = pr_desk_rs::update::UpdateClient::new(&proxy, token.as_deref())?;
                let dir = tempfile::Builder::new()
                    .prefix("pr-desk-rs-update-download-")
                    .tempdir()?;
                let archive = dir.path().join("update-archive");
                client.download(&update, &archive).await?;
                let prepared = tokio::task::spawn_blocking(move || {
                    crate::update_install::prepare_update(archive)
                })
                .await??;
                Ok::<crate::update_install::PreparedUpdate, anyhow::Error>(prepared)
            }
            .await
            .map_err(|error: anyhow::Error| error.to_string());
            inflight.store(false, Ordering::Release);
            worker::send(&tx, Msg::UpdatePreparationFinished { result });
        });
    }

    fn prefetch_avatars(&self, rows: Vec<Value>, generation: u64, profile: String) {
        let mut names = Vec::new();
        for row in &rows {
            if let Some(author) = row["author"]
                .as_str()
                .or_else(|| row["name"].as_str())
                .filter(|author| !author.is_empty())
            {
                names.push(("user".to_string(), author.to_string()));
            }
            names.extend(
                author_orgs(row)
                    .into_iter()
                    .map(|org| ("org".to_string(), org)),
            );
        }
        names.sort();
        names.dedup();
        for (kind, name) in names {
            let key = (kind.clone(), name.clone());
            if self.app.lock_recover().remote_avatars.contains_key(&key)
                || !self.avatar_inflight.lock_recover().insert(key.clone())
            {
                continue;
            }
            let client = self.client.clone();
            let tx = self.tx.clone();
            let app = self.app.clone();
            let inflight = self.avatar_inflight.clone();
            let profile = profile.clone();
            tokio::spawn(async move {
                let query = if kind == "org" { "?kind=org" } else { "" };
                let result = async {
                    let response = client
                        .send(client.request(
                            Method::GET,
                            &format!("/api/v1/avatars/{}{query}", path_segment(&name)),
                        ))
                        .await?;
                    let bytes = response.bytes().await?;
                    if bytes.len() < 64 || image::load_from_memory(&bytes).is_err() {
                        anyhow::bail!("invalid avatar response");
                    }
                    Ok::<_, anyhow::Error>(bytes)
                }
                .await;
                let mut updated = false;
                if let Ok(bytes) = result {
                    let mut current = app.lock_recover();
                    if generation != 0
                        && current.profile_generation == generation
                        && current.cfg.active_profile == profile
                    {
                        current
                            .remote_avatars
                            .insert(key.clone(), Arc::new(bytes.to_vec()));
                        updated = true;
                    }
                }
                inflight.lock_recover().remove(&key);
                if updated {
                    worker::send(&tx, Msg::StatusBarRefresh);
                }
            });
        }
    }
}

fn remote_pr_changes(fields: Vec<(String, Value)>) -> serde_json::Map<String, Value> {
    let mut changes = serde_json::Map::new();
    for (field, value) in fields {
        let value = match field.as_str() {
            "pinned" | "on_board" => match value.as_i64() {
                Some(0) => Value::Bool(false),
                Some(1) => Value::Bool(true),
                _ => value,
            },
            _ => value,
        };
        changes.insert(field, value);
    }
    changes
}

fn keys_json(keys: &[(String, i64)]) -> Vec<Value> {
    keys.iter()
        .map(|(repo, number)| json!({"repo": repo, "number": number}))
        .collect()
}

fn path_segment(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn pr_path(repo: &str, number: i64, suffix: &str) -> String {
    let (owner, name) = repo.split_once('/').unwrap_or(("_", "_"));
    let suffix = if suffix.is_empty() {
        String::new()
    } else {
        format!("/{suffix}")
    };
    format!(
        "/api/v1/prs/{}/{}/{number}{suffix}",
        path_segment(owner),
        path_segment(name)
    )
}

fn needs_you_row(value: &Value) -> NeedsYouRow {
    NeedsYouRow {
        kind: value["kind"].as_str().unwrap_or("").into(),
        repo: value["repo"].as_str().unwrap_or("").into(),
        number: value["number"].as_i64().unwrap_or(0),
        title: value["title"].as_str().unwrap_or("").into(),
        detail: value["detail"].as_str().unwrap_or("").into(),
        run_id: value["run_id"].as_i64().unwrap_or(0),
        decision_id: value["decision_id"].as_i64().unwrap_or(0),
        decision_kind: value["decision_kind"].as_str().unwrap_or("").into(),
        options: options(&value["options"]),
    }
}

fn options(value: &Value) -> Vec<(String, String)> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| {
            (
                option["id"].as_str().unwrap_or("").into(),
                option["label"].as_str().unwrap_or("").into(),
            )
        })
        .collect()
}

fn plain_convo(values: Vec<Value>) -> Vec<PlainConvoEntry> {
    values
        .iter()
        .map(|entry| PlainConvoEntry {
            kind: entry["kind"].as_str().unwrap_or("comment").into(),
            author: entry["author"].as_str().unwrap_or("").into(),
            time: entry["time"].as_str().unwrap_or("").into(),
            text: entry["text"].as_str().unwrap_or("").into(),
        })
        .collect()
}

fn panel_data(value: &Value) -> Result<PanelData> {
    let importance = &value["importance"];
    let review = &value["review"];
    let agent = &value["agent_review"];
    Ok(PanelData {
        repo: value["repo"]
            .as_str()
            .context("remote detail is missing repo")?
            .into(),
        number: value["number"]
            .as_i64()
            .context("remote detail is missing number")?,
        title: value["title"].as_str().unwrap_or("").into(),
        author: value["author"].as_str().unwrap_or("").into(),
        state: value["state"].as_str().unwrap_or("open").into(),
        ci: value["ci"].as_str().unwrap_or("").into(),
        updated: value["updated"].as_str().unwrap_or("").into(),
        priority: value["priority"].as_i64().unwrap_or(0) as i32,
        pinned: value["pinned"].as_bool().unwrap_or(false),
        on_board: value["on_board"].as_bool().unwrap_or(false),
        convo: plain_convo(value["convo"].as_array().cloned().unwrap_or_default()),
        checks_json: serde_json::to_string(&value["checks"]).unwrap_or_else(|_| "[]".into()),
        files_json: serde_json::to_string(&value["files"]).unwrap_or_else(|_| "[]".into()),
        importance: ImportanceProps {
            score: importance["score"].as_f64().map(|score| score as f32),
            factors: importance["factors"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|factor| ImportanceFactorProps {
                    group: factor["group"].as_str().unwrap_or("").into(),
                    label: factor["label"].as_str().unwrap_or("").into(),
                    label_key: factor["label_key"].as_str().unwrap_or("").into(),
                    points: factor["points"].as_i64().unwrap_or(0) as i32,
                    max_points: factor["max_points"].as_u64().unwrap_or(0) as u32,
                    evidence: factor["evidence"].as_str().unwrap_or("").into(),
                    rule_evidence: factor["rule_evidence"].as_str().unwrap_or("").into(),
                })
                .collect(),
            method: importance["method"].as_str().unwrap_or("").into(),
            version: importance["version"].as_str().unwrap_or("").into(),
            updated_at: importance["updated_at"].as_str().unwrap_or("").into(),
        },
        review: ReviewProps {
            has: review["has"].as_bool().unwrap_or(false),
            score: review["score"].as_f64().map(|score| score as f32),
            dimensions: review["dimensions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|dimension| {
                    (
                        dimension["label"].as_str().unwrap_or("").into(),
                        dimension["score"].as_f64().unwrap_or(0.0) as f32,
                    )
                })
                .collect(),
            summary: review["summary"].as_str().unwrap_or("").into(),
            size_line: review["size_line"].as_str().unwrap_or("").into(),
            flagged: review["flagged"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|flag| flag.as_str().map(str::to_string))
                .collect(),
            reviewed_at: review["reviewed_at"].as_str().unwrap_or("").into(),
            comments: review["comments"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|comment| pr_desk_rs::review_view::OcrCommentRow {
                    severity: comment["severity"].as_str().unwrap_or("other").into(),
                    category: comment["category"].as_str().unwrap_or("other").into(),
                    location: comment["location"].as_str().unwrap_or("").into(),
                    content: comment["content"].as_str().unwrap_or("").into(),
                })
                .collect(),
            head_sha: review["head_sha"].as_str().unwrap_or("").into(),
            scoring_version: review["scoring_version"].as_str().unwrap_or("").into(),
        },
        agent_review: AgentReviewProps {
            has: agent["has"].as_bool().unwrap_or(false),
            status: agent["status"].as_str().unwrap_or("").into(),
            reviewed_head_sha: agent["reviewed_head_sha"].as_str().unwrap_or("").into(),
            verdict: agent["verdict"].as_str().unwrap_or("").into(),
            summary: agent["summary"].as_str().unwrap_or("").into(),
            validation: agent["validation"].as_str().unwrap_or("").into(),
            error: agent["error"].as_str().unwrap_or("").into(),
            stale: agent["stale"].as_bool().unwrap_or(false),
            findings: agent["findings"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|finding| AgentFindingRow {
                    id: finding["id"].as_i64().unwrap_or(0),
                    severity: finding["severity"].as_str().unwrap_or("other").into(),
                    location: finding["location"].as_str().unwrap_or("").into(),
                    title: finding["title"].as_str().unwrap_or("").into(),
                    evidence: finding["evidence"].as_str().unwrap_or("").into(),
                    suggestion: finding["suggestion"].as_str().unwrap_or("").into(),
                    status: finding["status"].as_str().unwrap_or("open").into(),
                    human_status: finding["human_status"]
                        .as_str()
                        .unwrap_or("undecided")
                        .into(),
                    resolution_note: finding["resolution_note"].as_str().unwrap_or("").into(),
                })
                .collect(),
            decisions: agent["decisions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|decision| AgentDecisionRow {
                    id: decision["id"].as_i64().unwrap_or(0),
                    run_id: decision["run_id"].as_i64().unwrap_or(0),
                    kind: decision["kind"].as_str().unwrap_or("clarification").into(),
                    title: decision["title"].as_str().unwrap_or("").into(),
                    context: decision["context"].as_str().unwrap_or("").into(),
                    options: options(&decision["options"]),
                })
                .collect(),
        },
        review_status: value["review_status"].as_str().unwrap_or("").into(),
        review_progress: value["review_progress"].as_str().unwrap_or("").into(),
        review_log: value["review_log"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|line| line.as_str().map(str::to_string))
            .collect(),
        head_sha: value["head_sha"].as_str().unwrap_or("").into(),
    })
}

fn diff_line(value: &Value) -> (pr_desk_rs::diffview::LineKind, String, i32) {
    use pr_desk_rs::diffview::LineKind;
    let kind = match value["kind"].as_str().unwrap_or("ctx") {
        "add" => LineKind::Add,
        "del" => LineKind::Del,
        "hunk" => LineKind::Hunk,
        "meta" => LineKind::Meta,
        _ => LineKind::Ctx,
    };
    (
        kind,
        value["text"].as_str().unwrap_or("").into(),
        value["number"].as_i64().unwrap_or(0) as i32,
    )
}

fn diff_file(value: &Value) -> DiffFileData {
    DiffFileData {
        path: value["path"].as_str().unwrap_or("").into(),
        lines: value["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(diff_line)
            .collect(),
        expanded: value["expanded"].as_bool().unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_runtime(
        address: std::net::SocketAddr,
    ) -> (Runtime, Arc<Mutex<App>>, mpsc::Receiver<Msg>) {
        let client = RemoteClient::new(RemoteOptions {
            base_url: format!("http://{address}"),
            token: "placeholder-token".into(),
            proxy: String::new(),
        })
        .unwrap();
        let mut cfg = pr_desk_rs::config::Config::default();
        cfg.backend_mode = "remote".into();
        let app = Arc::new(Mutex::new(App::new(cfg, None)));
        let (tx, rx) = mpsc::channel();
        (
            Runtime {
                app: app.clone(),
                tx,
                client,
                pending: VecDeque::new(),
                generation: 1,
                last_sequence: 0,
                panel_heads: HashMap::new(),
                diff_heads: HashMap::new(),
                avatar_inflight: Arc::new(Mutex::new(HashSet::new())),
                update_check_inflight: Arc::new(AtomicBool::new(false)),
                update_preparation_inflight: Arc::new(AtomicBool::new(false)),
            },
            app,
            rx,
        )
    }

    #[test]
    fn update_changes_translate_internal_flags_to_api_bools() {
        let changes = remote_pr_changes(vec![
            ("pinned".into(), json!(0)),
            ("on_board".into(), json!(1)),
            ("priority".into(), json!(2)),
        ]);
        assert_eq!(changes["pinned"], Value::Bool(false));
        assert_eq!(changes["on_board"], Value::Bool(true));
        assert_eq!(changes["priority"], json!(2));
    }

    #[test]
    fn paths_escape_dynamic_segments_without_escaping_repo_separator() {
        assert_eq!(
            pr_path("owner/repo", 42, "live"),
            "/api/v1/prs/owner/repo/42/live"
        );
        assert_eq!(path_segment("bot[remote]"), "bot%5Bremote%5D");
        assert_eq!(path_segment("thread/1"), "thread%2F1");
    }

    #[test]
    fn detail_payload_maps_native_panel_and_agent_review() {
        let panel = panel_data(&json!({
            "repo": "owner/repo", "number": 7, "head_sha": "head",
            "convo": [{"author": "octocat", "text": "hello"}],
            "agent_review": {"has": true, "decisions": [{"id": 3, "options": [{"id": "a", "label": "Approve"}]}]}
        })).unwrap();
        assert_eq!(panel.number, 7);
        assert_eq!(panel.convo[0].author, "octocat");
        assert!(panel.agent_review.has);
        assert_eq!(panel.agent_review.decisions[0].options[0].1, "Approve");
    }

    #[tokio::test]
    async fn login_uses_bearer_origin_and_memory_cookie_and_accepts_empty_202() {
        use axum::{Router, http::HeaderMap, routing::post};

        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let login_tx = requests_tx.clone();
        let login = move |headers: HeaderMap| {
            let login_tx = login_tx.clone();
            async move {
                login_tx.send(headers).unwrap();
                (
                    StatusCode::NO_CONTENT,
                    [(
                        reqwest::header::SET_COOKIE.as_str(),
                        "pr_desk_session=placeholder-cookie; HttpOnly; Path=/",
                    )],
                )
            }
        };
        let command = move |headers: HeaderMap| {
            let requests_tx = requests_tx.clone();
            async move {
                requests_tx.send(headers).unwrap();
                StatusCode::ACCEPTED
            }
        };
        let app = Router::new()
            .route("/api/v1/session", post(login))
            .route("/api/v1/refresh", post(command));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let origin = format!("http://{address}");
        let mut client = RemoteClient::new(RemoteOptions {
            base_url: origin.clone(),
            token: "placeholder-token".into(),
            proxy: String::new(),
        })
        .unwrap();
        client.login().await.unwrap();
        client
            .command(Method::POST, "/api/v1/refresh", None)
            .await
            .unwrap();

        let login = requests_rx.recv().await.unwrap();
        assert_eq!(
            login[reqwest::header::AUTHORIZATION],
            "Bearer placeholder-token"
        );
        assert_eq!(login[reqwest::header::ORIGIN], origin);
        let command = requests_rx.recv().await.unwrap();
        assert_eq!(
            command[reqwest::header::COOKIE],
            "pr_desk_session=placeholder-cookie"
        );
        server.abort();
    }

    #[tokio::test]
    async fn batch_commands_chunk_at_api_limit_and_serialize_flags() {
        use axum::{
            Router,
            body::Bytes,
            extract::State,
            http::{Method as HttpMethod, Uri},
            routing::any,
        };

        type RequestRecord = (String, String, Value);
        let record = |State(requests): State<tokio::sync::mpsc::UnboundedSender<RequestRecord>>,
                      method: HttpMethod,
                      uri: Uri,
                      body: Bytes| async move {
            let payload = serde_json::from_slice(&body).unwrap_or(Value::Null);
            requests
                .send((method.to_string(), uri.path().to_string(), payload))
                .unwrap();
            let response = match (method.as_str(), uri.path()) {
                ("GET", "/api/v1/bootstrap") => json!({
                    "protocol_version": 1,
                    "profiles": ["local"],
                    "active_profile": "local"
                }),
                ("GET", "/api/v1/prs") => json!([]),
                ("GET", "/api/v1/inbox") => json!({"rows": []}),
                ("GET", "/api/v1/needs-you") => json!([]),
                _ => json!({"ok": true}),
            };
            axum::Json(response)
        };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(any(record)).with_state(requests_tx);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, _app, _messages) = test_runtime(address);
        let keys = (1..=205)
            .map(|number| ("owner/repo".to_string(), number))
            .collect::<Vec<(String, i64)>>();

        runtime
            .update_prs(
                keys.clone(),
                vec![("pinned".into(), json!(1)), ("on_board".into(), json!(0))],
            )
            .await
            .unwrap();
        runtime.delete_prs(keys.clone()).await.unwrap();
        runtime
            .copy_to_profile("archive".into(), keys)
            .await
            .unwrap();

        let requests =
            std::iter::from_fn(|| requests_rx.try_recv().ok()).collect::<Vec<RequestRecord>>();
        let chunk_lengths = |method: &str, path: &str| {
            requests
                .iter()
                .filter(|(actual_method, actual_path, _)| {
                    actual_method == method && actual_path == path
                })
                .map(|(_, _, body)| body["keys"].as_array().unwrap().len())
                .collect::<Vec<_>>()
        };
        assert_eq!(chunk_lengths("PATCH", "/api/v1/prs"), [100, 100, 5]);
        assert_eq!(chunk_lengths("DELETE", "/api/v1/prs"), [100, 100, 5]);
        assert_eq!(chunk_lengths("POST", "/api/v1/prs/copy"), [100, 100, 5]);
        assert!(
            requests
                .iter()
                .filter(|(method, path, _)| method == "PATCH" && path == "/api/v1/prs")
                .all(
                    |(_, _, body)| body["changes"]["pinned"] == Value::Bool(true)
                        && body["changes"]["on_board"] == Value::Bool(false)
                )
        );
        assert!(
            requests
                .iter()
                .filter(|(method, path, _)| method == "POST" && path == "/api/v1/prs/copy")
                .all(|(_, _, body)| body["target"] == "archive")
        );
        server.abort();
    }

    #[tokio::test]
    async fn partial_batch_failure_refreshes_authoritative_snapshot_before_returning() {
        use axum::{
            Router,
            body::Bytes,
            extract::State,
            http::{Method as HttpMethod, Uri},
            response::IntoResponse,
            routing::any,
        };

        let record = |State((requests, attempts)): State<(
            tokio::sync::mpsc::UnboundedSender<(String, String)>,
            Arc<std::sync::atomic::AtomicUsize>,
        )>,
                      method: HttpMethod,
                      uri: Uri,
                      _body: Bytes| async move {
            requests
                .send((method.to_string(), uri.path().to_string()))
                .unwrap();
            if method == HttpMethod::PATCH && attempts.fetch_add(1, Ordering::SeqCst) == 1 {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "chunk failed"})),
                )
                    .into_response();
            }
            let response = match (method.as_str(), uri.path()) {
                ("GET", "/api/v1/bootstrap") => json!({
                    "protocol_version": 1,
                    "profiles": ["local"],
                    "active_profile": "local"
                }),
                ("GET", "/api/v1/prs") => json!([{"repo": "owner/repo", "number": 1}]),
                ("GET", "/api/v1/inbox") => json!({"rows": []}),
                ("GET", "/api/v1/needs-you") => json!([]),
                _ => json!({"ok": true}),
            };
            axum::Json(response).into_response()
        };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = Router::new()
            .fallback(any(record))
            .with_state((requests_tx, attempts));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, _app, _messages) = test_runtime(address);
        let keys = (1..=205)
            .map(|number| ("owner/repo".to_string(), number))
            .collect::<Vec<(String, i64)>>();

        let error = runtime
            .update_prs(keys, vec![("pinned".into(), json!(1))])
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("chunk failed"));
        let requests = std::iter::from_fn(|| requests_rx.try_recv().ok())
            .map(|(method, path)| format!("{method} {path}"))
            .collect::<Vec<_>>();
        assert_eq!(
            requests,
            [
                "PATCH /api/v1/prs",
                "PATCH /api/v1/prs",
                "GET /api/v1/bootstrap",
                "GET /api/v1/prs",
                "GET /api/v1/inbox",
                "GET /api/v1/needs-you",
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn bootstrap_rejects_unsupported_protocol_before_mutating_state() {
        use axum::{Router, routing::get};

        let app = Router::new().route(
            "/api/v1/bootstrap",
            get(|| async {
                axum::Json(json!({
                    "protocol_version": 2,
                    "profiles": ["other"],
                    "active_profile": "other",
                    "total": 99
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, _messages) = test_runtime(address);
        app.lock_recover().total = 9;

        let error = runtime.load_bootstrap().await.unwrap_err();
        assert!(format!("{error:#}").contains("expected 1"));
        let app = app.lock_recover();
        assert_eq!(app.cfg.active_profile, "local");
        assert_eq!(app.total, 9);
        drop(app);
        server.abort();
    }

    #[tokio::test]
    async fn bootstrap_updates_remote_state_without_changing_local_language() {
        use axum::{Router, routing::get};

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api/v1/bootstrap",
            get(|| async {
                axum::Json(json!({
                    "protocol_version": 1,
                    "profiles": ["local", "server-profile"],
                    "active_profile": "server-profile",
                    "total": 42,
                    "tombstone_count": 7,
                    "kimi_enabled": true,
                    "github_configured": true,
                    "language": "zh"
                }))
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = RemoteClient::new(RemoteOptions {
            base_url: format!("http://{address}"),
            token: "placeholder-token".into(),
            proxy: String::new(),
        })
        .unwrap();
        let mut cfg = pr_desk_rs::config::Config::default();
        cfg.backend_mode = "remote".into();
        cfg.active_profile = "local".into();
        cfg.language = "en".into();
        let app = Arc::new(Mutex::new(App::new(cfg, None)));
        let (tx, rx) = mpsc::channel();
        let mut runtime = Runtime {
            app: app.clone(),
            tx,
            client,
            pending: VecDeque::new(),
            generation: 0,
            last_sequence: 0,
            panel_heads: HashMap::new(),
            diff_heads: HashMap::new(),
            avatar_inflight: Arc::new(Mutex::new(HashSet::new())),
            update_check_inflight: Arc::new(AtomicBool::new(false)),
            update_preparation_inflight: Arc::new(AtomicBool::new(false)),
        };
        tokio::time::timeout(Duration::from_secs(2), runtime.load_bootstrap())
            .await
            .expect("bootstrap must not deadlock")
            .unwrap();
        {
            let app = app.lock_recover();
            assert_eq!(app.cfg.active_profile, "server-profile");
            assert_eq!(app.cfg.language, "en");
            assert_eq!(app.total, 42);
            assert_eq!(app.tombstone_count, 7);
            assert!(app.remote_kimi_enabled);
            assert!(app.remote_github_configured);
            assert!(app.db.is_none());
        }
        let profiles = rx.try_iter().find_map(|msg| match msg {
            Msg::Profiles { names, active } => Some((names, active)),
            _ => None,
        });
        assert_eq!(
            profiles,
            Some((
                vec!["local".to_string(), "server-profile".to_string()],
                "server-profile".to_string()
            ))
        );
        server.abort();
    }

    #[tokio::test]
    async fn refresh_done_uses_event_open_count() {
        use axum::{Router, routing::get};

        let app = Router::new().route(
            "/api/v1/bootstrap",
            get(|| async {
                axum::Json(json!({
                    "protocol_version": 1,
                    "profiles": ["local"],
                    "active_profile": "local"
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, _app, messages) = test_runtime(address);

        runtime
            .event(json!({
                "seq": 1,
                "type": "operation_status",
                "status": "refresh_done",
                "open_count": 17
            }))
            .await
            .unwrap();
        let open_count = messages.try_iter().find_map(|message| match message {
            Msg::RefreshDone(count) => Some(count),
            _ => None,
        });
        assert_eq!(open_count, Some(17));
        server.abort();
    }

    #[tokio::test]
    async fn event_refreshes_are_scoped_merged_and_deduplicated() {
        use axum::{
            Router,
            extract::State,
            http::{Method as HttpMethod, Uri},
            routing::any,
        };

        fn drain_requests(
            requests: &mut tokio::sync::mpsc::UnboundedReceiver<(String, String)>,
        ) -> Vec<String> {
            std::iter::from_fn(|| requests.try_recv().ok())
                .map(|(method, path)| format!("{method} {path}"))
                .collect()
        }

        let record =
            |State(requests): State<tokio::sync::mpsc::UnboundedSender<(String, String)>>,
             method: HttpMethod,
             uri: Uri| async move {
                requests
                    .send((method.to_string(), uri.path().to_string()))
                    .unwrap();
                let response = match (method.as_str(), uri.path()) {
                    ("GET", "/api/v1/bootstrap") => json!({
                        "protocol_version": 1,
                        "profiles": ["local"],
                        "active_profile": "local"
                    }),
                    ("GET", "/api/v1/prs") => json!([]),
                    ("GET", "/api/v1/inbox") => json!({"rows": []}),
                    ("GET", "/api/v1/needs-you") => json!([]),
                    ("GET", "/api/v1/prs/owner/repo/7") => json!({
                        "repo": "owner/repo",
                        "number": 7,
                        "head_sha": "head-1",
                        "has_diff": true,
                        "files": [{"path": "src/lib.rs"}],
                        "convo": []
                    }),
                    ("GET", "/api/v1/prs/owner/repo/7/diff/0") => json!({
                        "head_sha": "head-1",
                        "path": "src/lib.rs",
                        "lines": [],
                        "total": 0
                    }),
                    _ => json!({"ok": true}),
                };
                axum::Json(response)
            };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(any(record)).with_state(requests_tx);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, _messages) = test_runtime(address);
        {
            let mut app = app.lock_recover();
            app.selected = Some(("owner/repo".into(), 7));
            app.rows = vec![json!({
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-1"
            })];
        }
        runtime
            .panel_heads
            .insert(("owner/repo".into(), 7), "head-1".into());

        runtime
            .event(json!({
                "seq": 1,
                "type": "operation_status",
                "status": "message",
                "text": "status only"
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());

        runtime
            .event(json!({
                "seq": 2,
                "type": "avatars_changed",
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-1"
            }))
            .await
            .unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            ["GET /api/v1/prs/owner/repo/7"]
        );
        runtime
            .event(json!({
                "seq": 3,
                "type": "avatars_changed",
                "repo": "owner/repo",
                "number": 8
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());

        runtime
            .event(json!({
                "seq": 4,
                "type": "diff_changed",
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-1"
            }))
            .await
            .unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            [
                "GET /api/v1/prs/owner/repo/7",
                "GET /api/v1/prs/owner/repo/7/diff/0"
            ]
        );
        runtime
            .event(json!({
                "seq": 5,
                "type": "diff_changed",
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-1"
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());
        runtime
            .event(json!({
                "seq": 6,
                "type": "diff_changed",
                "repo": "owner/repo",
                "number": 8,
                "head_sha": "other-head"
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());

        runtime
            .event(json!({"seq": 7, "type": "bootstrap_changed"}))
            .await
            .unwrap();
        assert_eq!(drain_requests(&mut requests_rx), ["GET /api/v1/bootstrap"]);

        runtime
            .events(vec![
                json!({
                    "seq": 8,
                    "type": "pr_changed",
                    "repo": "owner/repo",
                    "number": 7,
                    "head_sha": "head-1"
                }),
                json!({
                    "seq": 9,
                    "type": "pr_changed",
                    "repo": "owner/repo",
                    "number": 7,
                    "head_sha": "head-1"
                }),
                json!({"seq": 10, "type": "rows_changed"}),
                json!({"seq": 11, "type": "needs_you_changed"}),
            ])
            .await
            .unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            [
                "GET /api/v1/prs",
                "GET /api/v1/needs-you",
                "GET /api/v1/prs/owner/repo/7"
            ]
        );

        runtime
            .event(json!({"seq": 13, "type": "rows_changed"}))
            .await
            .unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            [
                "GET /api/v1/bootstrap",
                "GET /api/v1/prs",
                "GET /api/v1/inbox",
                "GET /api/v1/needs-you"
            ]
        );
        runtime
            .event(json!({
                "seq": 14,
                "type": "operation_status",
                "status": "message",
                "text": "status only"
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn failed_event_refresh_reconnects_resyncs_and_replays_sequence() {
        use axum::{
            Router,
            extract::{
                State,
                ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
            },
            http::{Method as HttpMethod, Uri},
            response::IntoResponse,
            routing::{any, get},
        };

        type TestState = (
            tokio::sync::mpsc::UnboundedSender<(String, String)>,
            Arc<std::sync::atomic::AtomicUsize>,
        );

        let events = |State(_): State<TestState>, upgrade: WebSocketUpgrade| async move {
            upgrade.on_upgrade(|mut socket: WebSocket| async move {
                let event = json!({"seq": 1, "type": "rows_changed"}).to_string();
                let _ = socket.send(WsMessage::Text(event.into())).await;
                while let Some(Ok(message)) = socket.next().await {
                    if matches!(message, WsMessage::Close(_)) {
                        break;
                    }
                }
            })
        };
        let record = |State((requests, prs_attempts)): State<TestState>,
                      method: HttpMethod,
                      uri: Uri| async move {
            requests
                .send((method.to_string(), uri.path().to_string()))
                .unwrap();
            if method == HttpMethod::GET
                && uri.path() == "/api/v1/prs"
                && prs_attempts.fetch_add(1, Ordering::SeqCst) == 1
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "event refresh failed"})),
                )
                    .into_response();
            }
            let response = match (method.as_str(), uri.path()) {
                ("GET", "/api/v1/bootstrap") => json!({
                    "protocol_version": 1,
                    "profiles": ["local"],
                    "active_profile": "local"
                }),
                ("GET", "/api/v1/prs") => json!([]),
                ("GET", "/api/v1/inbox") => json!({"rows": []}),
                ("GET", "/api/v1/needs-you") => json!([]),
                _ => json!({"ok": true}),
            };
            axum::Json(response).into_response()
        };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let prs_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = Router::new()
            .route("/api/v1/events", get(events))
            .fallback(any(record))
            .with_state((requests_tx, prs_attempts));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (runtime, app, _messages) = test_runtime(address);
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ready_tx, _ready_rx) = mpsc::sync_channel(1);
        let task = tokio::spawn(run(
            app,
            command_rx,
            runtime.tx.clone(),
            runtime.client.clone(),
            ready_tx,
            false,
        ));

        let expected = [
            "POST /api/v1/session",
            "GET /api/v1/bootstrap",
            "GET /api/v1/prs",
            "GET /api/v1/inbox",
            "GET /api/v1/needs-you",
            "GET /api/v1/prs",
            "POST /api/v1/session",
            "GET /api/v1/bootstrap",
            "GET /api/v1/prs",
            "GET /api/v1/inbox",
            "GET /api/v1/needs-you",
            "GET /api/v1/prs",
        ]
        .map(str::to_string)
        .to_vec();
        let mut observed = Vec::new();
        while observed.len() < expected.len() {
            let (method, path) = tokio::time::timeout(Duration::from_secs(6), requests_rx.recv())
                .await
                .expect("failed event should reconnect, resync, and accept the replayed sequence")
                .unwrap();
            observed.push(format!("{method} {path}"));
        }
        commands.send(Cmd::Shutdown).unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("remote runtime should shut down")
            .unwrap()
            .unwrap();
        assert_eq!(observed, expected);
        assert!(requests_rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn profile_change_closes_panel_and_rolls_back_sequence_when_resync_fails() {
        use axum::{Router, routing::any};

        let app = Router::new().fallback(any(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "snapshot unavailable"})),
            )
        }));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);
        {
            let mut app = app.lock_recover();
            app.selected = Some(("owner/repo".into(), 7));
            app.rows = vec![json!({
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "old-head"
            })];
        }
        let key = ("owner/repo".to_string(), 7);
        runtime.panel_heads.insert(key.clone(), "old-head".into());
        runtime.diff_heads.insert(key, "old-head".into());

        let error = runtime
            .event(json!({"seq": 1, "type": "profile_changed"}))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("snapshot unavailable"));
        assert_eq!(runtime.last_sequence, 0);
        assert!(runtime.panel_heads.is_empty());
        assert!(runtime.diff_heads.is_empty());
        assert!(matches!(messages.try_recv(), Ok(Msg::ClosePanel)));
        assert!(messages.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn forced_future_head_diff_is_not_cached_and_event_replay_refetches() {
        use axum::{
            Router,
            extract::State,
            http::{Method as HttpMethod, Uri},
            routing::any,
        };

        fn drain_requests(
            requests: &mut tokio::sync::mpsc::UnboundedReceiver<(String, String)>,
        ) -> Vec<String> {
            std::iter::from_fn(|| requests.try_recv().ok())
                .map(|(method, path)| format!("{method} {path}"))
                .collect()
        }

        let record = |State((requests, clear_head)): State<(
            tokio::sync::mpsc::UnboundedSender<(String, String)>,
            Arc<AtomicBool>,
        )>,
                      method: HttpMethod,
                      uri: Uri| async move {
            requests
                .send((method.to_string(), uri.path().to_string()))
                .unwrap();
            let clear_head = clear_head.load(Ordering::SeqCst);
            let response = match (method.as_str(), uri.path()) {
                ("GET", "/api/v1/prs/owner/repo/7") => {
                    let (head_sha, files) = if clear_head {
                        ("head-c", Vec::new())
                    } else {
                        ("head-b", vec![json!({"path": "src/lib.rs"})])
                    };
                    json!({
                        "repo": "owner/repo",
                        "number": 7,
                        "head_sha": head_sha,
                        "has_diff": !clear_head,
                        "files": files,
                        "convo": []
                    })
                }
                ("GET", "/api/v1/prs/owner/repo/7/diff/0") => json!({
                    "head_sha": "head-b",
                    "path": "src/lib.rs",
                    "lines": [],
                    "total": 0
                }),
                _ => json!({"ok": true}),
            };
            axum::Json(response)
        };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let clear_head = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .fallback(any(record))
            .with_state((requests_tx, clear_head.clone()));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);
        {
            let mut app = app.lock_recover();
            app.selected = Some(("owner/repo".into(), 7));
            app.rows = vec![json!({
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-a"
            })];
        }
        let key = ("owner/repo".to_string(), 7);
        runtime.panel_heads.insert(key.clone(), "head-a".into());

        runtime.load_diff("owner/repo", 7).await.unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            [
                "GET /api/v1/prs/owner/repo/7",
                "GET /api/v1/prs/owner/repo/7/diff/0"
            ]
        );
        assert!(!runtime.diff_heads.contains_key(&key));
        assert!(messages.try_iter().any(|message| matches!(
            message,
            Msg::DiffParsed { head_sha, .. } if head_sha == "head-b"
        )));

        app.lock_recover().rows[0]["head_sha"] = json!("head-b");
        runtime.panel_heads.insert(key.clone(), "head-b".into());
        runtime
            .event(json!({
                "seq": 1,
                "type": "diff_changed",
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-b"
            }))
            .await
            .unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            [
                "GET /api/v1/prs/owner/repo/7",
                "GET /api/v1/prs/owner/repo/7/diff/0"
            ]
        );
        assert_eq!(
            runtime.diff_heads.get(&key).map(String::as_str),
            Some("head-b")
        );
        runtime
            .event(json!({
                "seq": 2,
                "type": "diff_changed",
                "repo": "owner/repo",
                "number": 7,
                "head_sha": "head-b"
            }))
            .await
            .unwrap();
        assert!(drain_requests(&mut requests_rx).is_empty());

        clear_head.store(true, Ordering::SeqCst);
        app.lock_recover().rows[0]["head_sha"] = json!("head-c");
        runtime.load_panel("owner/repo", 7, false).await.unwrap();
        assert_eq!(
            drain_requests(&mut requests_rx),
            ["GET /api/v1/prs/owner/repo/7"]
        );
        assert!(!runtime.diff_heads.contains_key(&key));
        assert_eq!(
            runtime.panel_heads.get(&key).map(String::as_str),
            Some("head-c")
        );
        server.abort();
    }

    #[tokio::test]
    async fn avatar_prefetch_stores_user_and_org_bytes_in_app_cache() {
        use axum::{Router, routing::get};

        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let user_bytes = bytes.clone();
        let org_bytes = bytes.clone();
        let app = Router::new()
            .route(
                "/api/v1/avatars/octocat",
                get(move || {
                    let bytes = user_bytes.clone();
                    async move { bytes }
                }),
            )
            .route(
                "/api/v1/avatars/example-org",
                get(move || {
                    let bytes = org_bytes.clone();
                    async move { bytes }
                }),
            );
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = RemoteClient::new(RemoteOptions {
            base_url: format!("http://{address}"),
            token: "placeholder-token".into(),
            proxy: String::new(),
        })
        .unwrap();
        let mut cfg = pr_desk_rs::config::Config::default();
        cfg.backend_mode = "remote".into();
        cfg.active_profile = "server-profile".into();
        let app = Arc::new(Mutex::new(App::new(cfg, None)));
        let (tx, _rx) = mpsc::channel();
        let runtime = Runtime {
            app: app.clone(),
            tx,
            client,
            pending: VecDeque::new(),
            generation: 1,
            last_sequence: 0,
            panel_heads: HashMap::new(),
            diff_heads: HashMap::new(),
            avatar_inflight: Arc::new(Mutex::new(HashSet::new())),
            update_check_inflight: Arc::new(AtomicBool::new(false)),
            update_preparation_inflight: Arc::new(AtomicBool::new(false)),
        };
        runtime.prefetch_avatars(
            vec![json!({"author": "octocat", "author_orgs": ["example-org"]})],
            1,
            "server-profile".into(),
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if app.lock_recover().remote_avatars.len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("avatar responses should populate the app byte cache");
        let app = app.lock_recover();
        assert_eq!(
            app.remote_avatars
                .get(&("user".into(), "octocat".into()))
                .map(|bytes| bytes.as_slice()),
            Some(bytes.as_slice())
        );
        assert_eq!(
            app.remote_avatars
                .get(&("org".into(), "example-org".into()))
                .map(|bytes| bytes.as_slice()),
            Some(bytes.as_slice())
        );
        drop(app);
        server.abort();
    }

    #[tokio::test]
    async fn profile_switch_clears_old_profile_before_request_completes() {
        use axum::{Router, extract::State, routing::post};

        let switch = |State(started): State<tokio::sync::mpsc::UnboundedSender<()>>| async move {
            started.send(()).unwrap();
            std::future::pending::<StatusCode>().await
        };
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new()
            .route("/api/v1/profile", post(switch))
            .with_state(started_tx);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);
        let previous_generation = {
            let mut app = app.lock_recover();
            app.rows = vec![json!({"repo": "owner/repo", "number": 7})];
            crate::state::recompute_flat(&mut app);
            app.total = 1;
            app.selected = Some(("owner/repo".into(), 7));
            app.selection = app.view_visible.clone();
            app.gh_refreshing = true;
            app.sync_inflight = true;
            app.assigned_sync_inflight = true;
            app.inbox_fetching = true;
            app.inbox_loading_more = true;
            app.inbox_fetch_again = true;
            app.needs_you_loading = true;
            app.profile_generation
        };

        let task =
            tokio::spawn(async move { runtime.execute(Cmd::SwitchProfile("other".into())).await });
        tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
            .await
            .expect("profile request should start")
            .unwrap();
        {
            let app = app.lock_recover();
            assert!(app.rows.is_empty());
            assert!(app.flat.is_empty());
            assert!(app.view_visible.is_empty());
            assert_eq!(app.total, 0);
            assert!(app.selected.is_none());
            assert!(app.selection.is_empty());
            assert!(!app.gh_refreshing);
            assert!(!app.sync_inflight);
            assert!(!app.assigned_sync_inflight);
            assert!(!app.inbox_fetching);
            assert!(!app.inbox_loading_more);
            assert!(!app.inbox_fetch_again);
            assert!(!app.needs_you_loading);
            assert!(app.profile_generation > previous_generation);
        }
        assert!(
            messages
                .try_iter()
                .any(|message| matches!(message, Msg::ClosePanel))
        );
        task.abort();
        let _ = task.await;
        server.abort();
    }

    #[tokio::test]
    async fn failed_profile_switch_restores_authoritative_snapshot() {
        use axum::{
            Router,
            extract::State,
            http::{Method as HttpMethod, Uri},
            response::IntoResponse,
            routing::any,
        };

        let record =
            |State(requests): State<tokio::sync::mpsc::UnboundedSender<(String, String)>>,
             method: HttpMethod,
             uri: Uri| async move {
                requests
                    .send((method.to_string(), uri.path().to_string()))
                    .unwrap();
                if method == HttpMethod::POST {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({"error": "switch rejected"})),
                    )
                        .into_response();
                }
                let response = match uri.path() {
                    "/api/v1/bootstrap" => json!({
                        "protocol_version": 1,
                        "profiles": ["local", "other"],
                        "active_profile": "local",
                        "total": 1
                    }),
                    "/api/v1/prs" => json!([{"repo": "owner/repo", "number": 7}]),
                    "/api/v1/inbox" => json!({"rows": [{"id": "restored-thread"}]}),
                    "/api/v1/needs-you" => json!([{
                        "kind": "review",
                        "repo": "owner/repo",
                        "number": 7,
                        "title": "Restored review"
                    }]),
                    _ => json!({"ok": true}),
                };
                axum::Json(response).into_response()
            };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(any(record)).with_state(requests_tx);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);

        let error = runtime
            .execute(Cmd::SwitchProfile("other".into()))
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("failed to switch remote profile to other"));
        assert!(error.contains("switch rejected"));
        assert_eq!(app.lock_recover().cfg.active_profile, "local");
        assert_eq!(app.lock_recover().generation_profile, "local");
        assert_eq!(
            std::iter::from_fn(|| requests_rx.try_recv().ok()).collect::<Vec<_>>(),
            [
                ("POST".into(), "/api/v1/profile".into()),
                ("GET".into(), "/api/v1/bootstrap".into()),
                ("GET".into(), "/api/v1/prs".into()),
                ("GET".into(), "/api/v1/inbox".into()),
                ("GET".into(), "/api/v1/needs-you".into()),
            ]
        );

        let messages = messages.try_iter().collect::<Vec<_>>();
        assert_eq!(
            messages
                .iter()
                .filter(|message| matches!(message, Msg::ClosePanel))
                .count(),
            2
        );
        let rows = messages
            .iter()
            .rev()
            .find_map(|message| match message {
                Msg::Rows(rows) if !rows.is_empty() => Some(rows),
                _ => None,
            })
            .expect("restored rows should be sent to the UI");
        assert_eq!(rows[0]["repo"], "owner/repo");
        let inbox = messages
            .iter()
            .rev()
            .find_map(|message| match message {
                Msg::InboxRows(rows) if !rows.is_empty() => Some(rows),
                _ => None,
            })
            .expect("restored inbox should be sent to the UI");
        assert_eq!(inbox[0]["id"], "restored-thread");
        let needs_you = messages
            .iter()
            .rev()
            .find_map(|message| match message {
                Msg::NeedsYouLoaded(rows) if !rows.is_empty() => Some(rows),
                _ => None,
            })
            .expect("restored needs-you rows should be sent to the UI");
        assert_eq!(needs_you[0].title, "Restored review");
        server.abort();
    }

    #[tokio::test]
    async fn failed_profile_switch_keeps_previous_profile_when_recovery_fails() {
        use axum::{
            Router,
            http::{Method as HttpMethod, Uri},
            response::IntoResponse,
            routing::any,
        };

        let fail = |method: HttpMethod, uri: Uri| async move {
            let message = if method == HttpMethod::POST {
                "switch rejected"
            } else {
                assert_eq!(uri.path(), "/api/v1/bootstrap");
                "snapshot unavailable"
            };
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": message})),
            )
                .into_response()
        };
        let app = Router::new().fallback(any(fail));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);

        let error = runtime
            .execute(Cmd::SwitchProfile("other".into()))
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("switch rejected"));
        assert!(error.contains("restoring the previous profile snapshot also failed"));
        assert!(error.contains("snapshot unavailable"));
        let app = app.lock_recover();
        assert_eq!(app.cfg.active_profile, "local");
        assert_eq!(app.generation_profile, "local");
        drop(app);
        assert_eq!(
            messages
                .try_iter()
                .filter(|message| matches!(message, Msg::ClosePanel))
                .count(),
            2
        );
        server.abort();
    }

    #[tokio::test]
    async fn notification_detail_uses_and_returns_exact_thread_id() {
        use axum::{
            Router,
            body::Bytes,
            extract::State,
            http::{Method as HttpMethod, Uri},
            routing::any,
        };

        let detail =
            |State(requests): State<tokio::sync::mpsc::UnboundedSender<(String, String)>>,
             method: HttpMethod,
             uri: Uri,
             _body: Bytes| async move {
                requests
                    .send((method.to_string(), uri.path().to_string()))
                    .unwrap();
                if method == HttpMethod::GET {
                    axum::Json(json!({
                        "status": "ready",
                        "repo": "owner/repo",
                        "number": 7,
                        "convo": [],
                        "files": [],
                        "diff": []
                    }))
                } else {
                    axum::Json(json!({"ok": true}))
                }
            };
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(any(detail)).with_state(requests_tx);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (mut runtime, app, messages) = test_runtime(address);
        app.lock_recover().inbox = vec![json!({
            "id": "101",
            "repo": "owner/repo",
            "kind": "PullRequest",
            "url": "https://example.invalid/owner/repo/pull/7"
        })];

        runtime
            .execute(Cmd::FetchNotifDetail {
                thread_id: "202".into(),
                repo: "owner/repo".into(),
                number: 7,
                kind: "PullRequest".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            std::iter::from_fn(|| requests_rx.try_recv().ok()).collect::<Vec<_>>(),
            [
                ("POST".into(), "/api/v1/inbox/202/detail".into()),
                ("GET".into(), "/api/v1/inbox/202/detail".into()),
            ]
        );
        let thread_id = messages.try_iter().find_map(|message| match message {
            Msg::NotifDetail { thread_id, .. } => Some(thread_id),
            _ => None,
        });
        assert_eq!(thread_id.as_deref(), Some("202"));

        {
            let mut app = app.lock_recover();
            app.gh_refreshing = true;
            app.sync_inflight = true;
            app.assigned_sync_inflight = true;
            app.inbox_fetching = true;
            app.inbox_loading_more = true;
            app.inbox_fetch_again = true;
            app.needs_you_loading = true;
        }
        runtime.command_failed(
            Some(("202".into(), "owner/repo".into(), 7)),
            anyhow::anyhow!("detail failed"),
        );
        {
            let app = app.lock_recover();
            assert!(!app.gh_refreshing);
            assert!(!app.sync_inflight);
            assert!(!app.assigned_sync_inflight);
            assert!(!app.inbox_fetching);
            assert!(!app.inbox_loading_more);
            assert!(!app.inbox_fetch_again);
            assert!(!app.needs_you_loading);
        }
        let failed_thread = messages.try_iter().find_map(|message| match message {
            Msg::NotifDetailFailed { thread_id, .. } => Some(thread_id),
            _ => None,
        });
        assert_eq!(failed_thread.as_deref(), Some("202"));
        server.abort();
    }

    #[tokio::test]
    async fn background_spawn_is_nonblocking_and_shutdown_cancels_initial_snapshot() {
        use axum::{
            Router,
            extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
            routing::{get, post},
        };

        async fn events(socket: WebSocketUpgrade) -> impl axum::response::IntoResponse {
            socket.on_upgrade(|mut socket: WebSocket| async move {
                while let Some(Ok(message)) = socket.next().await {
                    if matches!(message, WsMessage::Close(_)) {
                        break;
                    }
                }
            })
        }
        let (snapshot_tx, mut snapshot_rx) = tokio::sync::mpsc::unbounded_channel();
        let snapshot = move || {
            let snapshot_tx = snapshot_tx.clone();
            async move {
                snapshot_tx.send(()).unwrap();
                tokio::time::sleep(Duration::from_secs(2)).await;
                axum::Json(json!({
                    "protocol_version": 1,
                    "profiles": ["local"],
                    "active_profile": "local"
                }))
            }
        };
        let app = Router::new()
            .route("/api/v1/session", post(|| async { StatusCode::NO_CONTENT }))
            .route("/api/v1/events", get(events))
            .route("/api/v1/bootstrap", get(snapshot));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut cfg = pr_desk_rs::config::Config::default();
        cfg.backend_mode = "remote".into();
        let app = Arc::new(Mutex::new(App::new(cfg, None)));
        let (tx, _messages) = mpsc::channel();
        let (commands, join) = spawn(
            app.clone(),
            tx,
            egui::Context::default(),
            RemoteOptions {
                base_url: format!("http://{address}"),
                token: "placeholder-token".into(),
                proxy: String::new(),
            },
            0,
        )
        .expect("background spawn must not wait for the initial snapshot");
        tokio::time::timeout(Duration::from_secs(1), snapshot_rx.recv())
            .await
            .expect("initial snapshot should start in the background")
            .unwrap();
        assert!(!app.lock_recover().remote_connected);
        commands.send(Cmd::Shutdown).unwrap();
        tokio::time::timeout(
            Duration::from_secs(1),
            tokio::task::spawn_blocking(move || join.join()),
        )
        .await
        .expect("shutdown must cancel an in-flight snapshot request")
        .unwrap()
        .unwrap();
        server.abort();
    }

    #[test]
    fn candidate_connects_to_real_server_and_updates_tombstones() {
        let db = pr_desk_rs::db::Db::open_memory().unwrap();
        db.upsert_pr(&json!({
            "repo": "owner/repo", "number": 7, "title": "remote integration",
            "author": "octocat", "head_sha": "head", "status": "pending",
            "source": "inbox"
        }))
        .unwrap();
        db.delete_prs(&[("owner/repo".into(), 7)]).unwrap();
        assert_eq!(db.tombstone_count().unwrap(), 1);
        let server_app = Arc::new(Mutex::new(App::new(
            pr_desk_rs::config::Config::default(),
            db,
        )));
        let (server_commands, _command_rx) = tokio::sync::mpsc::unbounded_channel();
        let token = "0123456789abcdef0123456789abcdef";
        let server = crate::web::start_embedded_with_dist(
            server_app.clone(),
            server_commands,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
            token.into(),
            false,
            None,
        )
        .unwrap();
        let mut cfg = pr_desk_rs::config::Config::default();
        cfg.backend_mode = "remote".into();
        let app = Arc::new(Mutex::new(App::new(cfg, None)));
        let (tx, _rx) = mpsc::channel();
        let mut backend = crate::backend::BackendSession::remote_candidate(
            app.clone(),
            tx,
            egui::Context::default(),
            RemoteOptions {
                base_url: server.url(),
                token: token.into(),
                proxy: String::new(),
            },
        )
        .unwrap();
        assert!(app.lock_recover().db.is_none());
        assert!(app.lock_recover().remote_connected);
        assert_eq!(app.lock_recover().tombstone_count, 1);

        backend.cmd_tx().send(Cmd::ClearTombstones).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while app.lock_recover().tombstone_count != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "remote clear-tombstones command did not update the snapshot"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            server_app
                .lock_recover()
                .db
                .as_ref()
                .unwrap()
                .tombstone_count()
                .unwrap(),
            0
        );
        backend.shutdown();
        server.stop().unwrap();
    }

    #[test]
    fn diff_payload_preserves_line_kinds_and_numbers() {
        let file = diff_file(&json!({"path": "src/lib.rs", "expanded": true, "lines": [
            {"kind": "hunk", "text": "@@ -1 +1 @@", "number": 0},
            {"kind": "add", "text": "+new", "number": 2}
        ]}));
        assert!(file.expanded);
        assert_eq!(file.lines[1].2, 2);
        assert!(matches!(
            file.lines[0].0,
            pr_desk_rs::diffview::LineKind::Hunk
        ));
    }
}
