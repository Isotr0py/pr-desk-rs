use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use egui_xterm_pty::{TerminalInput, TerminalIoError, TerminalSize};
use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, COOKIE, ORIGIN};
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tokio_tungstenite::tungstenite::{Error as WebSocketError, Message};

const COOKIE_NAME: &str = "pr_desk_session";
const MAX_INPUT_FRAME_BYTES: usize = 16 * 1024;
const COMMAND_QUEUE_CAPACITY: usize = 256;
const EVENT_QUEUE_CAPACITY: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub enum RemoteCredential {
    Token(String),
    Cookie(String),
}

impl RemoteCredential {
    pub fn token(token: impl Into<String>) -> Self {
        Self::Token(token.into())
    }

    pub fn cookie(cookie: impl Into<String>) -> Self {
        Self::Cookie(cookie.into())
    }

    fn cookie_header(&self) -> Result<String> {
        match self {
            Self::Token(token) => {
                let token = token.trim();
                if token.is_empty() {
                    bail!("remote token must not be empty");
                }
                let value = hex::encode(Sha256::digest(
                    format!("pr-desk-web-session-v1\0{token}").as_bytes(),
                ));
                Ok(format!("{COOKIE_NAME}={value}"))
            }
            Self::Cookie(cookie) => normalize_cookie(cookie),
        }
    }

    fn authorization_header(&self) -> Option<String> {
        match self {
            Self::Token(token) => Some(format!("Bearer {}", token.trim())),
            Self::Cookie(_) => None,
        }
    }
}

impl fmt::Debug for RemoteCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Token(_) => formatter.write_str("Token(<redacted>)"),
            Self::Cookie(_) => formatter.write_str("Cookie(<redacted>)"),
        }
    }
}

fn normalize_cookie(cookie: &str) -> Result<String> {
    let cookie = cookie.trim();
    if cookie.is_empty() {
        bail!("remote session cookie must not be empty");
    }
    let cookie = if cookie.contains('=') {
        cookie.to_string()
    } else {
        format!("{COOKIE_NAME}={cookie}")
    };
    let has_session = cookie.split(';').any(|part| {
        part.trim()
            .split_once('=')
            .is_some_and(|(name, value)| name == COOKIE_NAME && !value.is_empty())
    });
    if !has_session {
        bail!("remote Cookie header must contain {COOKIE_NAME}");
    }
    Ok(cookie)
}

#[derive(Clone, Debug)]
pub struct RemoteSession {
    base_url: Url,
    repo: String,
    number: i64,
    credential: RemoteCredential,
    fresh: bool,
}

impl RemoteSession {
    pub fn new(
        base_url: &str,
        repo: &str,
        number: i64,
        credential: RemoteCredential,
    ) -> Result<Self> {
        let mut base_url = Url::parse(base_url.trim()).context("invalid remote base URL")?;
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            bail!("remote base URL must be an HTTP(S) origin with an optional path");
        }
        let path = base_url.path().trim_end_matches('/').to_string();
        base_url.set_path(if path.is_empty() { "/" } else { &path });
        let (owner, repository) = repo
            .split_once('/')
            .filter(|(owner, repository)| {
                valid_repo_segment(owner) && valid_repo_segment(repository)
            })
            .ok_or_else(|| anyhow::anyhow!("remote repository must have owner/name form"))?;
        if repository.contains('/') || number <= 0 {
            bail!("remote repository or PR number is invalid");
        }
        Ok(Self {
            base_url,
            repo: format!("{owner}/{repository}"),
            number,
            credential,
            fresh: false,
        })
    }

    pub fn with_fresh(mut self, fresh: bool) -> Self {
        self.fresh = fresh;
        self
    }

    fn websocket_url(&self) -> Result<Url> {
        let mut url = self.base_url.clone();
        let (owner, repository) = self
            .repo
            .split_once('/')
            .expect("RemoteSession validates repository");
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("remote base URL cannot contain path segments"))?
            .pop_if_empty()
            .extend([
                "api",
                "v1",
                "prs",
                owner,
                repository,
                &self.number.to_string(),
                "kimi",
            ]);
        url.query_pairs_mut()
            .append_pair("fresh", if self.fresh { "1" } else { "0" });
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme)
            .map_err(|_| anyhow::anyhow!("failed to select remote WebSocket scheme"))?;
        Ok(url)
    }

    fn origin(&self) -> String {
        self.base_url.origin().ascii_serialization()
    }

    fn cookie_header(&self) -> Result<String> {
        self.credential.cookie_header()
    }

    fn build_request(&self) -> Result<Request<()>> {
        let url = self.websocket_url()?;
        let mut request = url
            .as_str()
            .into_client_request()
            .context("failed to construct remote WebSocket request")?;
        let cookie = HeaderValue::from_str(&self.cookie_header()?)
            .context("remote session cookie is not a valid HTTP header")?;
        let origin = HeaderValue::from_str(&self.origin())
            .context("remote Origin is not a valid HTTP header")?;
        request.headers_mut().insert(COOKIE, cookie);
        request.headers_mut().insert(ORIGIN, origin);
        if let Some(authorization) = self.credential.authorization_header() {
            let authorization = HeaderValue::from_str(&authorization)
                .context("remote token is not a valid HTTP header")?;
            request.headers_mut().insert(AUTHORIZATION, authorization);
        }
        Ok(request)
    }
}

fn valid_repo_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !matches!(segment, "." | "..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ClientControl {
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ServerControl {
    Ready,
    Exit { code: Option<u32> },
    Error { text: String },
}

fn client_control_json(control: &ClientControl) -> String {
    serde_json::to_string(control).expect("terminal control serialization is infallible")
}

fn server_control(text: &str) -> Result<ServerControl> {
    serde_json::from_str(text).context("invalid remote terminal control message")
}

fn remote_size(size: TerminalSize) -> TerminalSize {
    TerminalSize::new(size.cols.clamp(20, 500), size.rows.clamp(2, 200))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionPhase {
    Connecting,
    Connected,
    Ready,
    Exited,
    Failed,
    Closed,
}

#[derive(Debug)]
struct ConnectionState {
    generation: u64,
    phase: ConnectionPhase,
    exit_code: Option<Option<u32>>,
}

impl ConnectionState {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            phase: ConnectionPhase::Connecting,
            exit_code: None,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            ConnectionPhase::Exited | ConnectionPhase::Failed | ConnectionPhase::Closed
        )
    }

    fn apply(&mut self, event: &RemoteEvent) -> bool {
        if event.generation() != self.generation || self.phase == ConnectionPhase::Closed {
            return false;
        }
        match event {
            RemoteEvent::Connected { .. } if self.phase == ConnectionPhase::Connecting => {
                self.phase = ConnectionPhase::Connected;
            }
            RemoteEvent::Connected { .. } => return false,
            RemoteEvent::Output { .. } | RemoteEvent::Error { fatal: false, .. }
                if !self.is_terminal() => {}
            RemoteEvent::Ready { .. } if !self.is_terminal() => {
                self.phase = ConnectionPhase::Ready;
            }
            RemoteEvent::Exit { code, .. } if !self.is_terminal() => {
                self.phase = ConnectionPhase::Exited;
                self.exit_code = Some(*code);
            }
            RemoteEvent::Error { fatal: true, .. } if !self.is_terminal() => {
                self.phase = ConnectionPhase::Failed;
            }
            RemoteEvent::Closed { .. } => {
                if !self.is_terminal() {
                    self.phase = ConnectionPhase::Closed;
                }
            }
            _ => return false,
        }
        true
    }

    fn request_close(&mut self) {
        if !self.is_terminal() {
            self.phase = ConnectionPhase::Closed;
        }
    }
}

#[derive(Debug)]
enum RemoteEvent {
    Connected {
        generation: u64,
    },
    Output {
        generation: u64,
        bytes: Vec<u8>,
    },
    Ready {
        generation: u64,
    },
    Exit {
        generation: u64,
        code: Option<u32>,
    },
    Error {
        generation: u64,
        message: String,
        fatal: bool,
    },
    Closed {
        generation: u64,
    },
}

impl RemoteEvent {
    fn generation(&self) -> u64 {
        match self {
            Self::Connected { generation }
            | Self::Output { generation, .. }
            | Self::Ready { generation }
            | Self::Exit { generation, .. }
            | Self::Error { generation, .. }
            | Self::Closed { generation } => *generation,
        }
    }
}

enum RemoteCommand {
    Input(Vec<u8>),
    Resize(TerminalSize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shutdown {
    Open,
    Detach,
    Close,
}

pub struct RemoteTerminal {
    events: mpsc::Receiver<RemoteEvent>,
    commands: mpsc::Sender<RemoteCommand>,
    close: watch::Sender<Shutdown>,
    state: ConnectionState,
    pending: VecDeque<u8>,
    errors: VecDeque<TerminalIoError>,
    last_size: Option<TerminalSize>,
}

impl fmt::Debug for RemoteTerminal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteTerminal")
            .field("state", &self.state)
            .field("pending_bytes", &self.pending.len())
            .finish_non_exhaustive()
    }
}

impl RemoteTerminal {
    pub fn close(&mut self) {
        self.state.request_close();
        let _ = self.close.send(Shutdown::Close);
    }

    pub fn detach(&mut self) {
        self.state.request_close();
        if *self.close.borrow() == Shutdown::Open {
            let _ = self.close.send(Shutdown::Detach);
        }
    }

    pub fn exit_code(&self) -> Option<Option<u32>> {
        self.state.exit_code
    }

    fn pump_events(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    if !self.state.apply(&event) {
                        continue;
                    }
                    match event {
                        RemoteEvent::Output { bytes, .. } => self.pending.extend(bytes),
                        RemoteEvent::Error { message, .. } => {
                            self.errors.push_back(TerminalIoError::message(message));
                        }
                        _ => {}
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.state.apply(&RemoteEvent::Closed {
                        generation: self.state.generation,
                    });
                    break;
                }
            }
        }
    }

    fn disconnected(&mut self) -> TerminalIoError {
        self.state.apply(&RemoteEvent::Closed {
            generation: self.state.generation,
        });
        TerminalIoError::Closed
    }
}

impl TerminalInput for RemoteTerminal {
    fn poll_read(&mut self, buf: &mut [u8]) -> Result<usize, TerminalIoError> {
        self.pump_events();
        if buf.is_empty() {
            return if self.is_closed() {
                Err(TerminalIoError::Closed)
            } else {
                Ok(0)
            };
        }
        let (first, second) = self.pending.as_slices();
        let first_len = first.len().min(buf.len());
        buf[..first_len].copy_from_slice(&first[..first_len]);
        let second_len = second.len().min(buf.len() - first_len);
        buf[first_len..first_len + second_len].copy_from_slice(&second[..second_len]);
        let read = first_len + second_len;
        if read > 0 {
            self.pending.drain(..read);
            return Ok(read);
        }
        if let Some(error) = self.errors.pop_front() {
            return Err(error);
        }
        if self.state.is_terminal() {
            Err(TerminalIoError::Closed)
        } else {
            Ok(0)
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), TerminalIoError> {
        if self.state.is_terminal() {
            return Err(TerminalIoError::Closed);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        self.commands
            .try_send(RemoteCommand::Input(bytes.to_vec()))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    TerminalIoError::message("remote terminal input queue is full")
                }
                mpsc::error::TrySendError::Closed(_) => self.disconnected(),
            })
    }

    fn resize(&mut self, size: TerminalSize) -> Result<(), TerminalIoError> {
        if self.state.is_terminal() {
            return Err(TerminalIoError::Closed);
        }
        let size = remote_size(size);
        if self.last_size == Some(size) {
            return Ok(());
        }
        self.commands
            .try_send(RemoteCommand::Resize(size))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    TerminalIoError::message("remote terminal control queue is full")
                }
                mpsc::error::TrySendError::Closed(_) => self.disconnected(),
            })?;
        self.last_size = Some(size);
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.state.is_terminal() && self.pending.is_empty() && self.errors.is_empty()
    }
}

impl Drop for RemoteTerminal {
    fn drop(&mut self) {
        self.detach();
    }
}

type RepaintCallback = Arc<dyn Fn() + Send + Sync>;

pub fn spawn_remote(session: RemoteSession, ctx: &egui::Context) -> Result<RemoteTerminal> {
    let repaint = ctx.clone();
    spawn_remote_with_repaint(session, Box::new(move || repaint.request_repaint()))
}

fn spawn_remote_with_repaint(
    session: RemoteSession,
    repaint: Box<dyn Fn() + Send + Sync>,
) -> Result<RemoteTerminal> {
    let request = session.build_request()?;
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let (event_tx, event_rx) = mpsc::channel(EVENT_QUEUE_CAPACITY);
    let (command_tx, command_rx) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
    let (close_tx, close_rx) = watch::channel(Shutdown::Open);
    let repaint: RepaintCallback = Arc::from(repaint);
    let worker_repaint = repaint.clone();
    std::thread::Builder::new()
        .name("pr-desk-kimi-remote".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    if event_tx
                        .blocking_send(RemoteEvent::Error {
                            generation,
                            message: format!("failed to start remote terminal runtime: {error}"),
                            fatal: true,
                        })
                        .is_ok()
                    {
                        worker_repaint();
                    }
                    if event_tx
                        .blocking_send(RemoteEvent::Closed { generation })
                        .is_ok()
                    {
                        worker_repaint();
                    }
                    return;
                }
            };
            runtime.block_on(run_bridge(
                request,
                generation,
                command_rx,
                close_rx,
                event_tx,
                worker_repaint,
            ));
        })
        .context("failed to spawn remote terminal worker")?;
    Ok(RemoteTerminal {
        events: event_rx,
        commands: command_tx,
        close: close_tx,
        state: ConnectionState::new(generation),
        pending: VecDeque::new(),
        errors: VecDeque::new(),
        last_size: None,
    })
}

async fn emit(
    events: &mpsc::Sender<RemoteEvent>,
    repaint: &RepaintCallback,
    event: RemoteEvent,
) -> bool {
    if events.send(event).await.is_err() {
        return false;
    }
    repaint();
    true
}

fn shutdown_request(close: &watch::Receiver<Shutdown>) -> Shutdown {
    *close.borrow()
}

async fn wait_for_shutdown(close: &mut watch::Receiver<Shutdown>) -> Shutdown {
    loop {
        let shutdown = shutdown_request(close);
        if shutdown != Shutdown::Open {
            return shutdown;
        }
        if close.changed().await.is_err() {
            return Shutdown::Detach;
        }
    }
}

async fn run_bridge(
    request: Request<()>,
    generation: u64,
    commands: mpsc::Receiver<RemoteCommand>,
    close: watch::Receiver<Shutdown>,
    events: mpsc::Sender<RemoteEvent>,
    repaint: RepaintCallback,
) {
    run_bridge_with_connect_timeout(
        request,
        generation,
        commands,
        close,
        events,
        repaint,
        CONNECT_TIMEOUT,
    )
    .await;
}

async fn run_bridge_with_connect_timeout(
    request: Request<()>,
    generation: u64,
    mut commands: mpsc::Receiver<RemoteCommand>,
    mut close: watch::Receiver<Shutdown>,
    events: mpsc::Sender<RemoteEvent>,
    repaint: RepaintCallback,
    connect_timeout: Duration,
) {
    if let Err(error) = run_connection(
        request,
        generation,
        &mut commands,
        &mut close,
        &events,
        &repaint,
        connect_timeout,
    )
    .await
    {
        emit(
            &events,
            &repaint,
            RemoteEvent::Error {
                generation,
                message: error,
                fatal: true,
            },
        )
        .await;
    }
    emit(&events, &repaint, RemoteEvent::Closed { generation }).await;
}

fn connection_failure(error: WebSocketError) -> String {
    let detail = match &error {
        WebSocketError::Http(response) => response
            .body()
            .as_deref()
            .and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
            .and_then(|body| body["error"].as_str().map(str::to_string))
            .filter(|message| !message.trim().is_empty()),
        _ => None,
    };
    match detail {
        Some(detail) => format!("remote terminal connection failed: {error}: {detail}"),
        None => format!("remote terminal connection failed: {error}"),
    }
}

async fn run_connection(
    request: Request<()>,
    generation: u64,
    commands: &mut mpsc::Receiver<RemoteCommand>,
    close: &mut watch::Receiver<Shutdown>,
    events: &mpsc::Sender<RemoteEvent>,
    repaint: &RepaintCallback,
    connect_timeout: Duration,
) -> Result<(), String> {
    let connecting = tokio_tungstenite::connect_async(request);
    tokio::pin!(connecting);
    let (mut socket, _) = tokio::select! {
        biased;
        _ = wait_for_shutdown(close) => return Ok(()),
        result = tokio::time::timeout(connect_timeout, &mut connecting) => {
            match result {
                Ok(result) => result.map_err(connection_failure)?,
                Err(_) => return Err(format!("remote terminal connection timed out after {connect_timeout:?}")),
            }
        }
    };
    if !emit(events, repaint, RemoteEvent::Connected { generation }).await {
        shutdown_socket(&mut socket, commands, shutdown_request(close)).await;
        return Ok(());
    }

    loop {
        tokio::select! {
            biased;
            shutdown = wait_for_shutdown(close) => {
                shutdown_socket(&mut socket, commands, shutdown).await;
                return Ok(());
            }
            command = commands.recv() => {
                match command {
                    Some(command) => send_command(&mut socket, command).await?,
                    None => {
                        shutdown_socket(&mut socket, commands, shutdown_request(close)).await;
                        return Ok(());
                    }
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        if !emit(events, repaint, RemoteEvent::Output { generation, bytes: bytes.to_vec() }).await {
                            shutdown_socket(&mut socket, commands, shutdown_request(close)).await;
                            return Ok(());
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        match server_control(&text).map_err(|error| error.to_string())? {
                            ServerControl::Ready => {
                                if !emit(events, repaint, RemoteEvent::Ready { generation }).await {
                                    shutdown_socket(&mut socket, commands, shutdown_request(close)).await;
                                    return Ok(());
                                }
                            }
                            ServerControl::Exit { code } => {
                                emit(events, repaint, RemoteEvent::Exit { generation, code }).await;
                                let _ = socket.close(None).await;
                                return Ok(());
                            }
                            ServerControl::Error { text } => {
                                if !emit(events, repaint, RemoteEvent::Error { generation, message: text, fatal: false }).await {
                                    shutdown_socket(&mut socket, commands, shutdown_request(close)).await;
                                    return Ok(());
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        socket.flush().await.map_err(|error| format!("remote terminal ping failed: {error}"))?;
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(_))) | None | Some(Err(WebSocketError::ConnectionClosed)) => return Ok(()),
                    Some(Err(error)) => return Err(format!("remote terminal receive failed: {error}")),
                }
            }
        }
    }
}

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_command(socket: &mut ClientSocket, command: RemoteCommand) -> Result<(), String> {
    match command {
        RemoteCommand::Input(bytes) => {
            for chunk in bytes.chunks(MAX_INPUT_FRAME_BYTES) {
                socket
                    .send(Message::binary(chunk.to_vec()))
                    .await
                    .map_err(|error| format!("remote terminal input failed: {error}"))?;
            }
            Ok(())
        }
        RemoteCommand::Resize(size) => {
            send_control(
                socket,
                &ClientControl::Resize {
                    cols: size.cols,
                    rows: size.rows,
                },
            )
            .await
        }
    }
}

async fn flush_commands(socket: &mut ClientSocket, commands: &mut mpsc::Receiver<RemoteCommand>) {
    while let Ok(command) = commands.try_recv() {
        if send_command(socket, command).await.is_err() {
            break;
        }
    }
}

async fn send_control(socket: &mut ClientSocket, control: &ClientControl) -> Result<(), String> {
    socket
        .send(Message::text(client_control_json(control)))
        .await
        .map_err(|error| format!("remote terminal control failed: {error}"))
}

async fn shutdown_socket(
    socket: &mut ClientSocket,
    commands: &mut mpsc::Receiver<RemoteCommand>,
    shutdown: Shutdown,
) {
    match shutdown {
        Shutdown::Close => {
            flush_commands(socket, commands).await;
            close_socket(socket).await;
        }
        Shutdown::Open | Shutdown::Detach => detach_socket(socket).await,
    }
}

async fn detach_socket(socket: &mut ClientSocket) {
    let _ = socket.close(None).await;
}

async fn close_socket(socket: &mut ClientSocket) {
    let _ = send_control(socket, &ClientControl::Close).await;
    detach_socket(socket).await;
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{
        Request as ServerRequest, Response as ServerResponse,
    };
    use tokio_tungstenite::tungstenite::http::HeaderMap;

    use super::*;

    fn test_session(credential: RemoteCredential) -> RemoteSession {
        RemoteSession::new(
            "https://example.invalid/base/",
            "owner/repo",
            42,
            credential,
        )
        .unwrap()
    }

    #[test]
    fn request_normalizes_url_and_sets_cookie_origin_and_bearer_auth() {
        let session = RemoteSession::new(
            "https://example.invalid/base///",
            "owner/repo",
            42,
            RemoteCredential::token("test-token"),
        )
        .unwrap()
        .with_fresh(true);
        let request = session.build_request().unwrap();
        assert_eq!(
            request.uri().to_string(),
            "wss://example.invalid/base/api/v1/prs/owner/repo/42/kimi?fresh=1"
        );
        assert_eq!(request.headers()[ORIGIN], "https://example.invalid");
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer test-token");
        let cookie = request.headers()[COOKIE].to_str().unwrap();
        let value = cookie.strip_prefix("pr_desk_session=").unwrap();
        assert_eq!(value.len(), 64);
        assert!(value.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(!format!("{:?}", session.credential).contains("test-token"));
    }

    #[test]
    fn explicit_session_cookie_and_input_validation() {
        let session = test_session(RemoteCredential::cookie("session-value"));
        let request = session.build_request().unwrap();
        assert_eq!(request.headers()[COOKIE], "pr_desk_session=session-value");
        assert!(!request.headers().contains_key(AUTHORIZATION));
        assert_eq!(
            request.uri().to_string(),
            "wss://example.invalid/base/api/v1/prs/owner/repo/42/kimi?fresh=0"
        );
        let full_cookie = test_session(RemoteCredential::cookie(
            "pr_desk_session=session-value; theme=dark",
        ));
        assert_eq!(
            full_cookie.cookie_header().unwrap(),
            "pr_desk_session=session-value; theme=dark"
        );
        assert!(
            RemoteSession::new(
                "https://example.invalid",
                "missing-owner",
                1,
                RemoteCredential::cookie("session-value")
            )
            .is_err()
        );
        assert!(
            RemoteSession::new(
                "https://example.invalid",
                "owner/repo",
                0,
                RemoteCredential::cookie("session-value")
            )
            .is_err()
        );
        assert!(
            RemoteSession::new(
                "https://user@example.invalid",
                "owner/repo",
                1,
                RemoteCredential::cookie("session-value")
            )
            .is_err()
        );
        assert!(normalize_cookie("other=value").is_err());
        assert!(normalize_cookie("pr_desk_session=bad\r\nInjected: value").is_ok());
        assert!(
            test_session(RemoteCredential::cookie(
                "pr_desk_session=bad\r\nInjected: value"
            ))
            .build_request()
            .is_err()
        );
    }

    #[test]
    fn control_protocol_round_trips_and_clamps_dimensions() {
        assert_eq!(
            client_control_json(&ClientControl::Resize {
                cols: 120,
                rows: 40
            }),
            r#"{"type":"resize","cols":120,"rows":40}"#
        );
        assert_eq!(
            client_control_json(&ClientControl::Close),
            r#"{"type":"close"}"#
        );
        assert_eq!(
            server_control(r#"{"type":"ready"}"#).unwrap(),
            ServerControl::Ready
        );
        assert_eq!(
            server_control(r#"{"type":"exit","code":7}"#).unwrap(),
            ServerControl::Exit { code: Some(7) }
        );
        assert_eq!(
            server_control(r#"{"type":"exit","code":null}"#).unwrap(),
            ServerControl::Exit { code: None }
        );
        assert_eq!(
            server_control(r#"{"type":"error","text":"failed"}"#).unwrap(),
            ServerControl::Error {
                text: "failed".into()
            }
        );
        assert!(server_control(r#"{"type":"unknown"}"#).is_err());
        assert_eq!(
            remote_size(TerminalSize::with_pixels(1, 1000, 800, 600)),
            TerminalSize::new(20, 200)
        );
    }

    #[test]
    fn websocket_rejection_includes_server_error_body() {
        let response = tokio_tungstenite::tungstenite::http::Response::builder()
            .status(429)
            .body(Some(
                br#"{"error":"at most four Kimi sessions are allowed","code":"rate_limited"}"#
                    .to_vec(),
            ))
            .unwrap();
        let message = connection_failure(WebSocketError::Http(Box::new(response)));
        assert!(message.contains("429 Too Many Requests"));
        assert!(message.contains("at most four Kimi sessions are allowed"));
    }

    #[test]
    fn state_rejects_stale_generations_and_orders_replay_errors_and_exit() {
        let mut state = ConnectionState::new(2);
        assert!(!state.apply(&RemoteEvent::Output {
            generation: 1,
            bytes: b"stale".to_vec(),
        }));
        assert!(state.apply(&RemoteEvent::Connected { generation: 2 }));
        assert!(state.apply(&RemoteEvent::Output {
            generation: 2,
            bytes: b"replay".to_vec(),
        }));
        assert!(state.apply(&RemoteEvent::Ready { generation: 2 }));
        assert!(state.apply(&RemoteEvent::Error {
            generation: 2,
            message: "resize failed".into(),
            fatal: false,
        }));
        assert_eq!(state.phase, ConnectionPhase::Ready);
        assert!(state.apply(&RemoteEvent::Exit {
            generation: 2,
            code: Some(7),
        }));
        assert_eq!(state.exit_code, Some(Some(7)));
        assert!(!state.apply(&RemoteEvent::Output {
            generation: 2,
            bytes: b"late".to_vec(),
        }));
        assert!(state.apply(&RemoteEvent::Closed { generation: 2 }));
        assert_eq!(state.phase, ConnectionPhase::Exited);
    }

    #[test]
    fn terminal_drains_replay_before_error_and_close() {
        let generation = 9;
        let (event_tx, event_rx) = mpsc::channel(8);
        let (command_tx, _command_rx) = mpsc::channel(8);
        let (close_tx, _close_rx) = watch::channel(Shutdown::Open);
        let mut terminal = RemoteTerminal {
            events: event_rx,
            commands: command_tx,
            close: close_tx,
            state: ConnectionState::new(generation),
            pending: VecDeque::new(),
            errors: VecDeque::new(),
            last_size: None,
        };
        event_tx
            .try_send(RemoteEvent::Output {
                generation,
                bytes: b"replay".to_vec(),
            })
            .unwrap();
        event_tx
            .try_send(RemoteEvent::Error {
                generation,
                message: "server error".into(),
                fatal: false,
            })
            .unwrap();
        event_tx
            .try_send(RemoteEvent::Exit {
                generation,
                code: Some(7),
            })
            .unwrap();
        assert_eq!(terminal.exit_code(), None);
        let mut buf = [0_u8; 3];
        assert_eq!(terminal.poll_read(&mut buf), Ok(3));
        assert_eq!(terminal.exit_code(), Some(Some(7)));
        assert_eq!(&buf, b"rep");
        assert!(!terminal.is_closed());
        assert_eq!(terminal.poll_read(&mut buf), Ok(3));
        assert_eq!(&buf, b"lay");
        assert_eq!(
            terminal.poll_read(&mut buf),
            Err(TerminalIoError::message("server error"))
        );
        assert!(terminal.is_closed());
        assert_eq!(terminal.poll_read(&mut buf), Err(TerminalIoError::Closed));
        assert_eq!(terminal.write_bytes(b"x"), Err(TerminalIoError::Closed));
    }

    #[test]
    fn detach_closes_local_terminal_without_overriding_explicit_close() {
        let (event_tx, event_rx) = mpsc::channel(1);
        let (command_tx, _command_rx) = mpsc::channel(1);
        let (close_tx, close_rx) = watch::channel(Shutdown::Open);
        let mut terminal = RemoteTerminal {
            events: event_rx,
            commands: command_tx,
            close: close_tx,
            state: ConnectionState::new(1),
            pending: VecDeque::new(),
            errors: VecDeque::new(),
            last_size: None,
        };
        terminal.detach();
        assert!(terminal.is_closed());
        assert_eq!(*close_rx.borrow(), Shutdown::Detach);
        terminal.close();
        drop(terminal);
        assert_eq!(*close_rx.borrow(), Shutdown::Close);
        drop(event_tx);
    }

    async fn read_exactly(terminal: &mut RemoteTerminal, expected: usize) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut output = Vec::new();
            while output.len() < expected {
                let mut buf = [0_u8; 64];
                match terminal.poll_read(&mut buf) {
                    Ok(0) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Ok(count) => output.extend_from_slice(&buf[..count]),
                    Err(error) => panic!("remote read failed: {error}"),
                }
            }
            output
        })
        .await
        .unwrap()
    }

    fn header(headers: &HeaderMap, name: impl AsRef<str>) -> String {
        headers
            .get(name.as_ref())
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn websocket_bridge_uses_auth_binary_io_resize_and_close() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let session = RemoteSession::new(
            &format!("http://{address}"),
            "owner/repo",
            42,
            RemoteCredential::cookie("session-value"),
        )
        .unwrap();
        let expected_origin = session.origin();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_hdr_async(
                stream,
                |request: &ServerRequest, response: ServerResponse| {
                    assert_eq!(
                        header(request.headers(), "cookie"),
                        "pr_desk_session=session-value"
                    );
                    assert_eq!(header(request.headers(), "origin"), expected_origin);
                    Ok(response)
                },
            )
            .await
            .unwrap();
            socket
                .send(Message::binary(b"replay".to_vec()))
                .await
                .unwrap();
            socket
                .send(Message::text(r#"{"type":"ready"}"#))
                .await
                .unwrap();
            let first = socket.next().await.unwrap().unwrap();
            assert_eq!(first, Message::binary(vec![b'x'; MAX_INPUT_FRAME_BYTES]));
            let second = socket.next().await.unwrap().unwrap();
            assert_eq!(second, Message::binary(vec![b'x'; 3]));
            let resize = socket.next().await.unwrap().unwrap();
            assert_eq!(
                resize,
                Message::text(r#"{"type":"resize","cols":20,"rows":2}"#)
            );
            let close = socket.next().await.unwrap().unwrap();
            assert_eq!(close, Message::text(r#"{"type":"close"}"#));
        });
        let mut terminal = spawn_remote_with_repaint(session, Box::new(|| {})).unwrap();
        assert_eq!(read_exactly(&mut terminal, 6).await, b"replay");
        terminal
            .write_bytes(&vec![b'x'; MAX_INPUT_FRAME_BYTES + 3])
            .unwrap();
        terminal.resize(TerminalSize::new(1, 1)).unwrap();
        terminal.close();
        assert!(terminal.is_closed());
        drop(terminal);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_terminal_detaches_without_close_control() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let session = RemoteSession::new(
            &format!("http://{address}"),
            "owner/repo",
            42,
            RemoteCredential::cookie("session-value"),
        )
        .unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket
                .send(Message::binary(b"ready".to_vec()))
                .await
                .unwrap();
            match socket.next().await {
                Some(Ok(Message::Close(_))) | None => {}
                Some(Ok(message)) => panic!("detach sent unexpected message: {message:?}"),
                Some(Err(error)) => panic!("detach WebSocket failed: {error}"),
            }
        });
        let mut terminal = spawn_remote_with_repaint(session, Box::new(|| {})).unwrap();
        assert_eq!(read_exactly(&mut terminal, 5).await, b"ready");
        drop(terminal);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn websocket_upgrade_timeout_emits_fatal_error_and_closed() {
        use tokio::io::AsyncReadExt as _;

        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(30));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let session = RemoteSession::new(
            &format!("http://{address}"),
            "owner/repo",
            42,
            RemoteCredential::cookie("session-value"),
        )
        .unwrap();
        let request = session.build_request().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            let mut remainder = [0_u8; 1];
            let _ = stream.read(&mut remainder).await;
        });
        let (event_tx, mut event_rx) = mpsc::channel(8);
        let (_command_tx, command_rx) = mpsc::channel(8);
        let (_close_tx, close_rx) = watch::channel(Shutdown::Open);
        let generation = 17;
        let worker = tokio::spawn(run_bridge_with_connect_timeout(
            request,
            generation,
            command_rx,
            close_rx,
            event_tx,
            Arc::new(|| {}),
            Duration::from_millis(50),
        ));
        let event = tokio::time::timeout(Duration::from_secs(5), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            RemoteEvent::Error {
                generation: event_generation,
                message,
                fatal: true,
            } => {
                assert_eq!(event_generation, generation);
                assert!(message.contains("timed out"), "unexpected error: {message}");
            }
            other => panic!("expected fatal timeout error, got {other:?}"),
        }
        let event = tokio::time::timeout(Duration::from_secs(5), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            event,
            RemoteEvent::Closed {
                generation: event_generation
            } if event_generation == generation
        ));
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}
