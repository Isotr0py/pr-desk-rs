use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock, Weak};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

const PROMPT_QUEUE_CAPACITY: usize = 32;
const EVENT_CAPACITY: usize = 256;
const MAX_ENTRIES: usize = 256;
const MAX_ENTRY_TEXT: usize = 256 * 1024;
const MAX_TOOL_JSON: usize = 64 * 1024;
const MAX_PROTOCOL_LINE: usize = 1024 * 1024;
const MAX_STDERR: usize = 64 * 1024;
const MAX_RPC_ERROR_MESSAGE: usize = 4096;
const CONTROL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KimiKey {
    pub profile: String,
    pub repo: String,
    pub number: i64,
    pub workspace_root: PathBuf,
}

impl KimiKey {
    pub fn new(profile: String, repo: String, number: i64, workspace_root: &Path) -> Self {
        Self {
            profile,
            repo,
            number,
            workspace_root: workspace_root_identity(workspace_root),
        }
    }

    pub fn matches_workspace(
        &self,
        profile: &str,
        repo: &str,
        number: i64,
        workspace_root: &Path,
    ) -> bool {
        self.profile == profile
            && self.repo == repo
            && self.number == number
            && self.workspace_root == workspace_root_identity(workspace_root)
    }
}

fn workspace_root_identity(root: &Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PrContext {
    pub repo: String,
    pub number: i64,
    pub base_repo: String,
    pub base_sha: String,
    pub head_sha: String,
    pub title: String,
    pub body: String,
    pub diff: String,
}

impl PrContext {
    pub fn from_snapshot(
        snapshot: &crate::ocr::OcrGitSnapshot,
        meta: &Value,
        diff: String,
    ) -> Self {
        Self {
            repo: snapshot.repo().to_string(),
            number: snapshot.number(),
            base_repo: snapshot.base_repo().to_string(),
            base_sha: snapshot.base_sha().to_string(),
            head_sha: snapshot.head_sha().to_string(),
            title: meta["title"].as_str().unwrap_or("").to_string(),
            body: meta["body"].as_str().unwrap_or("").to_string(),
            diff,
        }
    }

    pub fn canonical_base_repo(&self) -> &str {
        if self.base_repo.is_empty() {
            &self.repo
        } else {
            &self.base_repo
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KimiSessionRecord {
    pub repo: String,
    pub number: i64,
    pub session_id: String,
    pub cwd: PathBuf,
    pub workspace_root: PathBuf,
    pub base_sha: String,
    pub head_sha: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KimiSessionStatus {
    Preparing,
    Ready,
    Running,
    Recovering,
    Closed,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KimiTurn {
    pub active: bool,
    #[serde(rename = "stopReason")]
    pub stop_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct KimiEntry {
    pub id: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(rename = "toolCall", skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KimiPermissionOption {
    #[serde(rename = "optionId")]
    pub option_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct KimiPermission {
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(rename = "toolCall")]
    pub tool_call: Value,
    pub options: Vec<KimiPermissionOption>,
}

#[derive(Clone, Debug, Serialize)]
pub struct KimiSnapshot {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub status: KimiSessionStatus,
    pub turn: KimiTurn,
    pub entries: Vec<KimiEntry>,
    #[serde(rename = "pendingPermissions")]
    pub pending_permissions: Vec<KimiPermission>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum KimiEvent {
    Snapshot {
        snapshot: KimiSnapshot,
    },
    EntryUpdated {
        entry: KimiEntry,
    },
    PermissionAdded {
        permission: KimiPermission,
    },
    PermissionRemoved {
        #[serde(rename = "requestId")]
        request_id: String,
    },
}

pub struct KimiSubscription {
    pub snapshot: KimiSnapshot,
    pub events: broadcast::Receiver<KimiEvent>,
}

#[derive(Clone)]
struct PendingPermission {
    public: KimiPermission,
    rpc_id: Value,
}

struct SessionState {
    snapshot: KimiSnapshot,
    record: KimiSessionRecord,
    permissions: HashMap<String, PendingPermission>,
    streams: HashMap<String, String>,
    next_entry: u64,
}

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

struct KimiSessionInner {
    instance_id: u64,
    state: RwLock<SessionState>,
    events: broadcast::Sender<KimiEvent>,
    closed: AtomicBool,
    generation: AtomicU64,
    needs_bind: AtomicBool,
    close_notify: Notify,
}

pub struct KimiSession {
    inner: Arc<KimiSessionInner>,
    prompt_tx: mpsc::Sender<String>,
}

impl KimiSession {
    pub fn instance_id(&self) -> u64 {
        self.inner.instance_id
    }

    pub fn record(&self) -> KimiSessionRecord {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .record
            .clone()
    }

    pub fn snapshot(&self) -> KimiSnapshot {
        self.inner.snapshot()
    }

    pub fn subscribe(&self) -> KimiSubscription {
        self.inner.subscribe()
    }
}

impl KimiSessionInner {
    fn new(record: KimiSessionRecord) -> Arc<Self> {
        Arc::new(Self {
            instance_id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            state: RwLock::new(SessionState {
                snapshot: KimiSnapshot {
                    session_id: record.session_id.clone(),
                    status: KimiSessionStatus::Preparing,
                    turn: KimiTurn {
                        active: false,
                        stop_reason: None,
                    },
                    entries: Vec::new(),
                    pending_permissions: Vec::new(),
                    error: None,
                },
                record,
                permissions: HashMap::new(),
                streams: HashMap::new(),
                next_entry: 0,
            }),
            events: broadcast::channel(EVENT_CAPACITY).0,
            closed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            needs_bind: AtomicBool::new(false),
            close_notify: Notify::new(),
        })
    }

    fn snapshot(&self) -> KimiSnapshot {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .clone()
    }

    fn subscribe(&self) -> KimiSubscription {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        KimiSubscription {
            snapshot: state.snapshot.clone(),
            events: self.events.subscribe(),
        }
    }

    fn set_status(&self, status: KimiSessionStatus, error: Option<String>) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if (self.closed.load(Ordering::Acquire) || state.snapshot.closed_status())
            && status != KimiSessionStatus::Closed
        {
            return;
        }
        state.snapshot.status = status;
        state.snapshot.error = error;
        let snapshot = state.snapshot.clone();
        let _ = self.events.send(KimiEvent::Snapshot { snapshot });
    }

    fn set_record_session(&self, session_id: String, cwd: &Path) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            return;
        }
        state.record.session_id = session_id.clone();
        state.record.cwd = cwd.to_path_buf();
        state.record.updated_at = crate::db::now();
        state.snapshot.session_id = session_id;
    }

    fn next_entry_id(state: &mut SessionState, prefix: &str) -> String {
        state.next_entry += 1;
        format!("{}:{}", prefix, state.next_entry)
    }

    fn push_entry(&self, kind: &str, text: String) -> Option<KimiEntry> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            return None;
        }
        let entry = KimiEntry {
            id: Self::next_entry_id(&mut state, kind),
            kind: kind.to_string(),
            text: truncate_text(&text, MAX_ENTRY_TEXT),
            status: None,
            tool_call: None,
        };
        state.snapshot.entries.push(entry.clone());
        trim_entries(&mut state);
        let _ = self.events.send(KimiEvent::EntryUpdated {
            entry: entry.clone(),
        });
        Some(entry)
    }

    fn update_entry(&self, id: &str, update: impl FnOnce(&mut KimiEntry)) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            return;
        }
        let Some(entry) = state
            .snapshot
            .entries
            .iter_mut()
            .find(|entry| entry.id == id)
        else {
            return;
        };
        update(entry);
        entry.text = truncate_text(&entry.text, MAX_ENTRY_TEXT);
        if let Some(tool_call) = &entry.tool_call {
            entry.tool_call = Some(bound_json(tool_call, MAX_TOOL_JSON));
        }
        let entry = entry.clone();
        let _ = self.events.send(KimiEvent::EntryUpdated { entry });
    }

    fn apply_update(&self, generation: u64, update: &Value) {
        if self.closed.load(Ordering::Acquire)
            || (generation != 0 && self.generation.load(Ordering::Acquire) != generation)
        {
            return;
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        if kind == "user_message_chunk" && self.snapshot().turn.active {
            return;
        }
        match kind {
            "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk" => {
                let entry_kind = match kind {
                    "user_message_chunk" => "user",
                    "agent_message_chunk" => "assistant",
                    _ => "thought",
                };
                let text = content_text(&update["content"]);
                if text.is_empty() {
                    return;
                }
                let supplied_id = update["messageId"]
                    .as_str()
                    .or_else(|| update["id"].as_str())
                    .filter(|id| !id.is_empty());
                let entry_id = {
                    let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
                        return;
                    }
                    if let Some(id) = supplied_id {
                        let id = format!("{entry_kind}:{id}");
                        if state.snapshot.entries.iter().any(|entry| entry.id == id) {
                            id
                        } else {
                            state.snapshot.entries.push(KimiEntry {
                                id: id.clone(),
                                kind: entry_kind.to_string(),
                                text: String::new(),
                                status: None,
                                tool_call: None,
                            });
                            trim_entries(&mut state);
                            id
                        }
                    } else if let Some(id) = state.streams.get(kind) {
                        id.clone()
                    } else {
                        let id = Self::next_entry_id(&mut state, entry_kind);
                        state.streams.insert(kind.to_string(), id.clone());
                        state.snapshot.entries.push(KimiEntry {
                            id: id.clone(),
                            kind: entry_kind.to_string(),
                            text: String::new(),
                            status: None,
                            tool_call: None,
                        });
                        trim_entries(&mut state);
                        id
                    }
                };
                self.update_entry(&entry_id, |entry| entry.text.push_str(&text));
            }
            "tool_call" | "tool_call_update" => {
                let Some(id) = update["toolCallId"].as_str() else {
                    return;
                };
                let entry_id = format!("tool:{id}");
                let exists = self
                    .state
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .snapshot
                    .entries
                    .iter()
                    .any(|entry| entry.id == entry_id);
                if !exists {
                    let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
                        return;
                    }
                    state.snapshot.entries.push(KimiEntry {
                        id: entry_id.clone(),
                        kind: "tool".to_string(),
                        text: update["title"].as_str().unwrap_or("").to_string(),
                        status: None,
                        tool_call: Some(json!({ "toolCallId": id })),
                    });
                    trim_entries(&mut state);
                }
                let bounded = bound_json(update, MAX_TOOL_JSON);
                self.update_entry(&entry_id, |entry| {
                    if let Some(title) = update["title"].as_str() {
                        entry.text = title.to_string();
                    }
                    entry.status = update["status"].as_str().map(str::to_string);
                    entry.tool_call = Some(bounded);
                });
            }
            "plan" => {
                let id = "plan".to_string();
                let exists = self
                    .state
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .snapshot
                    .entries
                    .iter()
                    .any(|entry| entry.id == id);
                if !exists {
                    let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
                        return;
                    }
                    state.snapshot.entries.push(KimiEntry {
                        id: id.clone(),
                        kind: "plan".to_string(),
                        text: String::new(),
                        status: None,
                        tool_call: None,
                    });
                    trim_entries(&mut state);
                }
                let text = update["entries"].to_string();
                self.update_entry(&id, |entry| entry.text = text);
            }
            _ => {}
        }
    }

    fn add_permission(&self, generation: u64, rpc_id: Value, params: &Value) -> bool {
        if self.closed.load(Ordering::Acquire)
            || (generation != 0 && self.generation.load(Ordering::Acquire) != generation)
        {
            return false;
        }
        let request_id = opaque_id(&rpc_id);
        let options = params["options"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .filter_map(|option| {
                        Some(KimiPermissionOption {
                            option_id: option["optionId"].as_str()?.to_string(),
                            name: option["name"].as_str().unwrap_or("").to_string(),
                            kind: option["kind"].as_str().map(str::to_string),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let public = KimiPermission {
            request_id: request_id.clone(),
            tool_call: bound_json(&params["toolCall"], MAX_TOOL_JSON),
            options,
        };
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire)
            || state.snapshot.closed_status()
            || (generation != 0 && self.generation.load(Ordering::Acquire) != generation)
        {
            return false;
        }
        if state.permissions.contains_key(&request_id) {
            return true;
        }
        state.permissions.insert(
            request_id,
            PendingPermission {
                public: public.clone(),
                rpc_id,
            },
        );
        state.snapshot.pending_permissions.push(public.clone());
        let _ = self
            .events
            .send(KimiEvent::PermissionAdded { permission: public });
        true
    }

    fn validate_permission_option(&self, request_id: &str, option_id: &str) -> Result<()> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let permission = state
            .permissions
            .get(request_id)
            .ok_or_else(|| anyhow!("permission request is already resolved or unknown"))?;
        if !permission
            .public
            .options
            .iter()
            .any(|option| option.option_id == option_id)
        {
            bail!("unknown permission option id");
        }
        Ok(())
    }

    fn take_permission(&self, request_id: &str) -> Result<PendingPermission> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            bail!("Kimi session is closed");
        }
        let permission = state
            .permissions
            .remove(request_id)
            .ok_or_else(|| anyhow!("permission request is already resolved or unknown"))?;
        state
            .snapshot
            .pending_permissions
            .retain(|item| item.request_id != request_id);
        let _ = self.events.send(KimiEvent::PermissionRemoved {
            request_id: request_id.to_string(),
        });
        Ok(permission)
    }

    fn clear_permissions(&self) -> Vec<PendingPermission> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        let permissions = state
            .permissions
            .drain()
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
        state.snapshot.pending_permissions.clear();
        for permission in &permissions {
            let _ = self.events.send(KimiEvent::PermissionRemoved {
                request_id: permission.public.request_id.clone(),
            });
        }
        permissions
    }

    fn begin_turn(&self) -> bool {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            return false;
        }
        state.streams.clear();
        state.snapshot.turn = KimiTurn {
            active: true,
            stop_reason: None,
        };
        state.snapshot.status = KimiSessionStatus::Running;
        state.snapshot.error = None;
        let snapshot = state.snapshot.clone();
        let _ = self.events.send(KimiEvent::Snapshot { snapshot });
        true
    }

    fn finish_turn(&self, stop_reason: &str, status: KimiSessionStatus, error: Option<String>) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || state.snapshot.closed_status() {
            return;
        }
        state.snapshot.turn.active = false;
        state.snapshot.turn.stop_reason = Some(stop_reason.to_string());
        state.snapshot.status = status;
        state.snapshot.error = error;
        let snapshot = state.snapshot.clone();
        let _ = self.events.send(KimiEvent::Snapshot { snapshot });
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.clear_permissions();
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.snapshot.status = KimiSessionStatus::Closed;
        state.snapshot.turn.active = false;
        state.snapshot.turn.stop_reason = Some("closed".to_string());
        let snapshot = state.snapshot.clone();
        let _ = self.events.send(KimiEvent::Snapshot { snapshot });
        self.close_notify.notify_waiters();
    }
}

trait ClosedStatus {
    fn closed_status(&self) -> bool;
}

impl ClosedStatus for KimiSnapshot {
    fn closed_status(&self) -> bool {
        self.status == KimiSessionStatus::Closed
    }
}

fn trim_entries(state: &mut SessionState) {
    if state.snapshot.entries.len() > MAX_ENTRIES {
        let remove = state.snapshot.entries.len() - MAX_ENTRIES;
        state.snapshot.entries.drain(0..remove);
        state
            .streams
            .retain(|_, id| state.snapshot.entries.iter().any(|entry| &entry.id == id));
    }
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn bound_json(value: &Value, max: usize) -> Value {
    let Ok(encoded) = serde_json::to_string(value) else {
        return Value::Null;
    };
    if encoded.len() <= max {
        value.clone()
    } else {
        Value::String(truncate_text(&encoded, max))
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(content_text).collect(),
        Value::Object(_) => content["text"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn opaque_id(id: &Value) -> String {
    match id {
        Value::String(id) => format!("s:{id}"),
        _ => format!("j:{}", id),
    }
}

#[derive(Debug)]
enum IncomingMessage {
    Response {
        id: u64,
        body: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

fn parse_incoming(message: Value) -> Result<IncomingMessage> {
    let object = message
        .as_object()
        .ok_or_else(|| anyhow!("JSON-RPC message is not an object"))?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        bail!("JSON-RPC version is not 2.0");
    }
    let method = object.get("method").and_then(Value::as_str);
    match (method, object.get("id")) {
        (Some(method), Some(id)) => Ok(IncomingMessage::Request {
            id: id.clone(),
            method: method.to_string(),
            params: object.get("params").cloned().unwrap_or_else(|| json!({})),
        }),
        (Some(method), None) => Ok(IncomingMessage::Notification {
            method: method.to_string(),
            params: object.get("params").cloned().unwrap_or_else(|| json!({})),
        }),
        (None, Some(Value::Number(id))) => {
            let id = id
                .as_u64()
                .ok_or_else(|| anyhow!("outgoing response id is not an unsigned integer"))?;
            Ok(IncomingMessage::Response {
                id,
                body: Value::Object(object.clone()),
            })
        }
        _ => bail!("JSON-RPC message has no valid method or numeric response id"),
    }
}

fn take_response(
    pending: &mut HashMap<u64, oneshot::Sender<Result<Value>>>,
    id: u64,
) -> Option<oneshot::Sender<Result<Value>>> {
    pending.remove(&id)
}

#[derive(Clone, Debug)]
struct Disconnected {
    generation: u64,
    reason: &'static str,
}

fn rpc_error_message(error: &Value) -> String {
    let code = error["code"].as_i64().unwrap_or(-32603);
    let message = error["message"].as_str().unwrap_or("");
    if message.is_empty() {
        format!("Kimi ACP JSON-RPC error {code}")
    } else {
        format!(
            "Kimi ACP JSON-RPC error {code}: {}",
            truncate_text(message, MAX_RPC_ERROR_MESSAGE)
        )
    }
}

fn permission_cancelled_response(id: &Value) -> Value {
    json!({
        "jsonrpc":"2.0","id":id,
        "result":{"outcome":{"outcome":"cancelled"}}
    })
}

struct Connection {
    generation: u64,
    writer: Mutex<ChildStdin>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    next_id: AtomicU64,
    alive: AtomicBool,
    established: AtomicBool,
    process: Weak<ProcessShared>,
    _child: Mutex<Child>,
    stderr: Arc<StdMutex<VecDeque<u8>>>,
}

impl Connection {
    async fn write(&self, value: &Value) -> Result<()> {
        if !self.alive.load(Ordering::Acquire) {
            bail!("Kimi ACP connection is closed");
        }
        let mut encoded = serde_json::to_vec(value)?;
        encoded.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&encoded).await?;
        writer.flush().await?;
        Ok(())
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if let Err(error) = self.write(&request).await {
            self.pending.lock().await.remove(&id);
            return Err(error);
        }
        rx.await
            .map_err(|_| anyhow!("Kimi ACP request was interrupted"))?
    }

    async fn request_control(self: &Arc<Self>, method: &str, params: Value) -> Result<Value> {
        match tokio::time::timeout(CONTROL_TIMEOUT, self.request(method, params)).await {
            Ok(result) => result,
            Err(_) => {
                self.disconnect("Kimi ACP control request timed out").await;
                Err(anyhow!("Kimi ACP control request timed out"))
            }
        }
    }

    async fn handle(self: &Arc<Self>, message: Value) -> Result<()> {
        match parse_incoming(message)? {
            IncomingMessage::Response { id, body } => {
                if let Some(response) = take_response(&mut *self.pending.lock().await, id) {
                    let result = if let Some(error) = body.get("error") {
                        Err(anyhow!(rpc_error_message(error)))
                    } else {
                        Ok(body.get("result").cloned().unwrap_or(Value::Null))
                    };
                    let _ = response.send(result);
                }
            }
            IncomingMessage::Notification { method, params } => {
                if method == "session/update" {
                    if let Some(session) = self.process.upgrade().and_then(|process| {
                        process.find_session(params["sessionId"].as_str().unwrap_or(""))
                    }) {
                        session.apply_update(self.generation, &params["update"]);
                    }
                }
            }
            IncomingMessage::Request { id, method, params } => {
                if method == "session/request_permission" {
                    let accepted = self
                        .process
                        .upgrade()
                        .and_then(|process| {
                            process.find_session(params["sessionId"].as_str().unwrap_or(""))
                        })
                        .is_some_and(|session| {
                            session.add_permission(self.generation, id.clone(), &params)
                        });
                    if accepted {
                        return Ok(());
                    }
                    self.write(&permission_cancelled_response(&id)).await?;
                    return Ok(());
                }
                self.write(&json!({
                    "jsonrpc":"2.0","id":id,
                    "error":{"code":-32601,"message":"Method not found"}
                }))
                .await?;
            }
        }
        Ok(())
    }

    async fn disconnect(&self, reason: &'static str) {
        if !self.alive.swap(false, Ordering::AcqRel) {
            return;
        }
        let pending = std::mem::take(&mut *self.pending.lock().await);
        for (_, response) in pending {
            let _ = response.send(Err(anyhow!("Kimi ACP connection was interrupted")));
        }
        if self.established.load(Ordering::Acquire) {
            if let Some(process) = self.process.upgrade() {
                let _ = process.disconnected.send(Disconnected {
                    generation: self.generation,
                    reason,
                });
            }
        }
        let mut child = self._child.lock().await;
        let _ = child.kill().await;
    }
}

struct ProcessState {
    connection: Option<Arc<Connection>>,
    next_generation: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct ProcessConfig {
    cli_path: PathBuf,
    workspace_root: PathBuf,
    env: Vec<(String, String)>,
}

struct ProcessShared {
    config: RwLock<ProcessConfig>,
    state: Mutex<ProcessState>,
    sessions: StdMutex<HashMap<String, Weak<KimiSessionInner>>>,
    disconnected: broadcast::Sender<Disconnected>,
}

impl ProcessShared {
    fn new(cli_path: PathBuf, workspace_root: PathBuf, env: Vec<(String, String)>) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(ProcessConfig {
                cli_path,
                workspace_root,
                env,
            }),
            state: Mutex::new(ProcessState {
                connection: None,
                next_generation: 0,
            }),
            sessions: StdMutex::new(HashMap::new()),
            disconnected: broadcast::channel(64).0,
        })
    }

    fn reconfigure(
        &self,
        cli_path: PathBuf,
        workspace_root: PathBuf,
        env: Vec<(String, String)>,
    ) -> bool {
        let replacement = ProcessConfig {
            cli_path,
            workspace_root,
            env,
        };
        let mut config = self.config.write().unwrap_or_else(|e| e.into_inner());
        if *config == replacement {
            return false;
        }
        *config = replacement;
        true
    }

    async fn disconnect_current(&self) {
        let connection = self.state.lock().await.connection.clone();
        if let Some(connection) = connection {
            connection
                .disconnect("Kimi ACP configuration changed")
                .await;
        }
    }

    fn find_session(&self, session_id: &str) -> Option<Arc<KimiSessionInner>> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .and_then(Weak::upgrade)
    }

    fn register(&self, session: &Arc<KimiSessionInner>, generation: u64) {
        let session_id = session
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .record
            .session_id
            .clone();
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, Arc::downgrade(session));
        session.generation.store(generation, Ordering::Release);
    }

    fn unregister(&self, session: &Arc<KimiSessionInner>) {
        let session_id = session
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .record
            .session_id
            .clone();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let same = sessions
            .get(&session_id)
            .and_then(Weak::upgrade)
            .is_some_and(|current| Arc::ptr_eq(&current, session));
        if same {
            sessions.remove(&session_id);
        }
    }

    async fn ensure_connection(self: &Arc<Self>) -> Result<Arc<Connection>> {
        let mut state = self.state.lock().await;
        if let Some(connection) = &state.connection {
            if connection.alive.load(Ordering::Acquire) {
                return Ok(connection.clone());
            }
        }
        state.next_generation += 1;
        let generation = state.next_generation;
        let config = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut child = Command::new(&config.cli_path);
        child
            .arg("acp")
            .current_dir(&config.workspace_root)
            .envs(config.env.iter().map(|(key, value)| (key, value)))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = child.spawn().with_context(|| "failed to start Kimi ACP")?;
        let stdin = child
            .stdin
            .take()
            .context("Kimi ACP stdin is unavailable")?;
        let stdout = child
            .stdout
            .take()
            .context("Kimi ACP stdout is unavailable")?;
        let stderr = child
            .stderr
            .take()
            .context("Kimi ACP stderr is unavailable")?;
        let connection = Arc::new(Connection {
            generation,
            writer: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            established: AtomicBool::new(false),
            process: Arc::downgrade(self),
            _child: Mutex::new(child),
            stderr: Arc::new(StdMutex::new(VecDeque::new())),
        });
        spawn_reader(&connection, stdout);
        spawn_stderr(&connection, stderr);
        let initialized = connection
            .request_control(
                "initialize",
                json!({
                    "protocolVersion":1,
                    "clientInfo":{"name":"pr-desk-rs","version":env!("CARGO_PKG_VERSION")},
                    "clientCapabilities":{
                        "fs":{"readTextFile":false,"writeTextFile":false},
                        "terminal":false
                    }
                }),
            )
            .await;
        match initialized {
            Ok(_) => {
                connection.established.store(true, Ordering::Release);
                state.connection = Some(connection.clone());
                Ok(connection)
            }
            Err(error) => {
                connection
                    .disconnect("Kimi ACP initialization failed")
                    .await;
                Err(error)
            }
        }
    }

    async fn request_on(
        self: &Arc<Self>,
        connection: &Arc<Connection>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        connection.request_control(method, params).await
    }

    async fn notify_current(&self, session: &Arc<KimiSessionInner>, method: &str, params: Value) {
        let generation = session.generation.load(Ordering::Acquire);
        let connection = self.state.lock().await.connection.clone();
        if let Some(connection) = connection.filter(|connection| {
            connection.generation == generation && connection.alive.load(Ordering::Acquire)
        }) {
            let _ = connection
                .write(&json!({"jsonrpc":"2.0","method":method,"params":params}))
                .await;
        }
    }

    async fn close_current(&self, session: &Arc<KimiSessionInner>, session_id: &str) {
        let generation = session.generation.load(Ordering::Acquire);
        let connection = self.state.lock().await.connection.clone();
        if let Some(connection) = connection.filter(|connection| {
            connection.generation == generation && connection.alive.load(Ordering::Acquire)
        }) {
            let (method, params) = session_close_request(session_id);
            if tokio::time::timeout(CLOSE_TIMEOUT, connection.request_control(method, params))
                .await
                .is_err()
            {
                connection
                    .disconnect("Kimi ACP close request timed out")
                    .await;
            }
        }
    }

    async fn respond_cancelled(&self, session: &Arc<KimiSessionInner>, rpc_id: Value) {
        let generation = session.generation.load(Ordering::Acquire);
        let connection = self.state.lock().await.connection.clone();
        if let Some(connection) = connection.filter(|connection| {
            connection.generation == generation && connection.alive.load(Ordering::Acquire)
        }) {
            let _ = connection
                .write(&json!({
                    "jsonrpc":"2.0","id":rpc_id,
                    "result":{"outcome":{"outcome":"cancelled"}}
                }))
                .await;
        }
    }

    async fn respond_permission(
        &self,
        session: &Arc<KimiSessionInner>,
        permission: PendingPermission,
        option_id: &str,
    ) -> Result<()> {
        if !permission
            .public
            .options
            .iter()
            .any(|option| option.option_id == option_id)
        {
            bail!("unknown permission option id");
        }
        let generation = session.generation.load(Ordering::Acquire);
        let connection = self.state.lock().await.connection.clone();
        let connection = connection
            .filter(|connection| connection.generation == generation)
            .ok_or_else(|| anyhow!("Kimi ACP connection is unavailable"))?;
        connection
            .write(&json!({
                "jsonrpc":"2.0","id":permission.rpc_id,
                "result":{"outcome":{"outcome":"selected","optionId":option_id}}
            }))
            .await
    }
}

async fn read_protocol_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    bytes: &mut Vec<u8>,
) -> std::io::Result<usize> {
    bytes.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(0);
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        if bytes.len() + take > MAX_PROTOCOL_LINE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "protocol line too large",
            ));
        }
        bytes.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            return Ok(bytes.len());
        }
    }
}

fn spawn_reader(connection: &Arc<Connection>, stdout: tokio::process::ChildStdout) {
    let connection = connection.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut bytes = Vec::new();
        let reason = loop {
            match read_protocol_line(&mut reader, &mut bytes).await {
                Ok(0) => break "Kimi ACP process exited",
                Ok(_) => {
                    while bytes
                        .last()
                        .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
                    {
                        bytes.pop();
                    }
                    if bytes.is_empty() {
                        continue;
                    }
                    let message = match serde_json::from_slice::<Value>(&bytes) {
                        Ok(message) => message,
                        Err(_) => break "Kimi ACP protocol error: invalid JSON",
                    };
                    if connection.handle(message).await.is_err() {
                        break "Kimi ACP protocol error: invalid message";
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    break "Kimi ACP protocol error: message too large";
                }
                Err(_) => break "Kimi ACP stdout read failed",
            }
        };
        connection.disconnect(reason).await;
    });
}

fn spawn_stderr(connection: &Arc<Connection>, mut stderr: tokio::process::ChildStderr) {
    let connection = connection.clone();
    tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        while let Ok(read) = stderr.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            let mut captured = connection.stderr.lock().unwrap_or_else(|e| e.into_inner());
            captured.extend(&buffer[..read]);
            while captured.len() > MAX_STDERR {
                captured.pop_front();
            }
        }
    });
}

enum ManagerCommand {
    Open {
        key: KimiKey,
        open_id: u64,
        context: PrContext,
        cwd: PathBuf,
        saved: Option<KimiSessionRecord>,
        fresh: bool,
        response: std::sync::mpsc::Sender<Result<Arc<KimiSession>>>,
    },
    Prompt {
        key: KimiKey,
        instance_id: u64,
        text: String,
        response: oneshot::Sender<Result<()>>,
    },
    Cancel {
        key: KimiKey,
        instance_id: u64,
        response: oneshot::Sender<Result<()>>,
    },
    Close {
        key: KimiKey,
        instance_id: u64,
        response: oneshot::Sender<Result<()>>,
    },
    Permission {
        key: KimiKey,
        instance_id: u64,
        request_id: String,
        option_id: String,
        response: oneshot::Sender<Result<()>>,
    },
    Reconfigure {
        cli_path: PathBuf,
        workspace_root: PathBuf,
        env: Vec<(String, String)>,
    },
    Shutdown,
}

type SharedSessions = Arc<StdMutex<HashMap<KimiKey, Weak<KimiSession>>>>;
type SharedOpenRequests = Arc<StdMutex<HashMap<KimiKey, u64>>>;

struct ManagerInner {
    commands: mpsc::UnboundedSender<ManagerCommand>,
    sessions: SharedSessions,
    latest_open: SharedOpenRequests,
    next_open: AtomicU64,
    thread: StdMutex<Option<std::thread::JoinHandle<()>>>,
    shutdown: AtomicBool,
}

#[derive(Clone)]
pub struct KimiManager {
    inner: Arc<ManagerInner>,
}

impl KimiManager {
    pub fn new(
        cli_path: PathBuf,
        workspace_root: PathBuf,
        env: Vec<(String, String)>,
    ) -> Result<Self> {
        let (commands, receiver) = mpsc::unbounded_channel();
        let sessions = SharedSessions::default();
        let actor_sessions = sessions.clone();
        let latest_open = SharedOpenRequests::default();
        let actor_latest_open = latest_open.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("kimi-acp-io")
            .build()?;
        let thread = std::thread::Builder::new()
            .name("kimi-acp-actor".to_string())
            .spawn(move || {
                runtime.block_on(manager_actor(
                    cli_path,
                    workspace_root,
                    env,
                    receiver,
                    actor_sessions,
                    actor_latest_open,
                ))
            })?;
        Ok(Self {
            inner: Arc::new(ManagerInner {
                commands,
                sessions,
                latest_open,
                next_open: AtomicU64::new(1),
                thread: StdMutex::new(Some(thread)),
                shutdown: AtomicBool::new(false),
            }),
        })
    }

    pub fn open_session(
        &self,
        key: KimiKey,
        context: PrContext,
        cwd: PathBuf,
        saved: Option<KimiSessionRecord>,
        fresh: bool,
    ) -> Result<Arc<KimiSession>> {
        self.ensure_running()?;
        let open_id = self.inner.next_open.fetch_add(1, Ordering::Relaxed);
        register_open_request(&self.inner.latest_open, &key, open_id);
        let (tx, rx) = std::sync::mpsc::channel();
        self.inner
            .commands
            .send(ManagerCommand::Open {
                key,
                open_id,
                context,
                cwd,
                saved,
                fresh,
                response: tx,
            })
            .map_err(|_| anyhow!("Kimi manager is shut down"))?;
        rx.recv()
            .map_err(|_| anyhow!("Kimi manager stopped while opening a session"))?
    }

    pub async fn prompt(&self, key: &KimiKey, instance_id: u64, text: String) -> Result<()> {
        self.async_command(|response| ManagerCommand::Prompt {
            key: key.clone(),
            instance_id,
            text,
            response,
        })
        .await
    }

    pub async fn cancel(&self, key: &KimiKey, instance_id: u64) -> Result<()> {
        self.async_command(|response| ManagerCommand::Cancel {
            key: key.clone(),
            instance_id,
            response,
        })
        .await
    }

    pub async fn close(&self, key: &KimiKey, instance_id: u64) -> Result<()> {
        self.async_command(|response| ManagerCommand::Close {
            key: key.clone(),
            instance_id,
            response,
        })
        .await
    }

    pub async fn respond_permission(
        &self,
        key: &KimiKey,
        instance_id: u64,
        request_id: &str,
        option_id: &str,
    ) -> Result<()> {
        self.async_command(|response| ManagerCommand::Permission {
            key: key.clone(),
            instance_id,
            request_id: request_id.to_string(),
            option_id: option_id.to_string(),
            response,
        })
        .await
    }

    pub fn reconfigure(
        &self,
        cli_path: PathBuf,
        workspace_root: PathBuf,
        env: Vec<(String, String)>,
    ) -> Result<()> {
        self.ensure_running()?;
        self.inner
            .commands
            .send(ManagerCommand::Reconfigure {
                cli_path,
                workspace_root,
                env,
            })
            .map_err(|_| anyhow!("Kimi manager is shut down"))
    }

    pub fn lookup_session(&self, key: &KimiKey) -> Option<Arc<KimiSession>> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return None;
        }
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .and_then(Weak::upgrade)
    }

    pub fn shutdown(&self) {
        if self.inner.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.inner.commands.send(ManagerCommand::Shutdown);
        if let Some(thread) = self
            .inner
            .thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = thread.join();
        }
    }

    fn ensure_running(&self) -> Result<()> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            bail!("Kimi manager is shut down");
        }
        Ok(())
    }

    async fn async_command(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<()>>) -> ManagerCommand,
    ) -> Result<()> {
        self.ensure_running()?;
        let (tx, rx) = oneshot::channel();
        self.inner
            .commands
            .send(command(tx))
            .map_err(|_| anyhow!("Kimi manager is shut down"))?;
        rx.await
            .map_err(|_| anyhow!("Kimi manager stopped while handling a command"))?
    }
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        let _ = self.commands.send(ManagerCommand::Shutdown);
        if let Some(thread) = self
            .thread
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = thread.join();
        }
    }
}

fn matching_session<'a>(
    sessions: &'a HashMap<KimiKey, Arc<KimiSession>>,
    key: &KimiKey,
    instance_id: u64,
) -> Result<&'a Arc<KimiSession>> {
    match sessions.get(key) {
        Some(session)
            if session.instance_id() == instance_id
                && !session.inner.closed.load(Ordering::Acquire) =>
        {
            Ok(session)
        }
        _ => Err(anyhow!("Kimi session instance is stale or not open")),
    }
}

fn remove_shared_session(shared: &SharedSessions, key: &KimiKey, session: &Arc<KimiSession>) {
    let mut sessions = shared.lock().unwrap_or_else(|e| e.into_inner());
    let same = sessions
        .get(key)
        .and_then(Weak::upgrade)
        .is_some_and(|current| Arc::ptr_eq(&current, session));
    if same {
        sessions.remove(key);
    }
}

fn register_open_request(latest: &SharedOpenRequests, key: &KimiKey, open_id: u64) {
    latest
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.clone())
        .and_modify(|latest_id| *latest_id = (*latest_id).max(open_id))
        .or_insert(open_id);
}

fn open_is_latest(latest: &SharedOpenRequests, key: &KimiKey, open_id: u64) -> bool {
    latest
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .is_some_and(|latest_id| *latest_id == open_id)
}

async fn manager_actor(
    cli_path: PathBuf,
    workspace_root: PathBuf,
    env: Vec<(String, String)>,
    mut commands: mpsc::UnboundedReceiver<ManagerCommand>,
    shared_sessions: SharedSessions,
    latest_open: SharedOpenRequests,
) {
    let process = ProcessShared::new(cli_path, workspace_root, env);
    let mut sessions: HashMap<KimiKey, Arc<KimiSession>> = HashMap::new();
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while let Some(command) = commands.recv().await {
        match command {
            ManagerCommand::Open {
                key,
                open_id,
                context,
                cwd,
                saved,
                fresh,
                response,
            } => {
                if !open_is_latest(&latest_open, &key, open_id) {
                    let _ = response.send(Err(anyhow!("Kimi session open was superseded")));
                    continue;
                }
                if !fresh {
                    let existing = sessions
                        .get(&key)
                        .filter(|session| !session.inner.closed.load(Ordering::Acquire))
                        .cloned();
                    if let Some(existing) = existing {
                        if existing.snapshot().status == KimiSessionStatus::Error {
                            recover_session(&process, &existing.inner).await;
                        }
                        let _ = response.send(Ok(existing));
                        continue;
                    }
                }
                let saved = if fresh { None } else { saved };
                let result = open_session(&process, &key, &context, &cwd, saved).await;
                match result {
                    Ok((session, receiver)) => {
                        if !open_is_latest(&latest_open, &key, open_id) {
                            close_session(&process, &session).await;
                            let _ = response.send(Err(anyhow!("Kimi session open was superseded")));
                            continue;
                        }
                        let old = sessions.insert(key.clone(), session.clone());
                        shared_sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key, Arc::downgrade(&session));
                        if let Some(old) = old {
                            close_session(&process, &old).await;
                        }
                        workers.push(spawn_session_worker(
                            process.clone(),
                            session.inner.clone(),
                            receiver,
                        ));
                        let _ = response.send(Ok(session));
                    }
                    Err(error) => {
                        let _ = response.send(Err(error));
                    }
                }
            }
            ManagerCommand::Prompt {
                key,
                instance_id,
                text,
                response,
            } => {
                let result = matching_session(&sessions, &key, instance_id).and_then(|session| {
                    session
                        .prompt_tx
                        .try_send(text)
                        .map_err(|error| anyhow!("Kimi prompt queue rejected the prompt: {error}"))
                });
                let _ = response.send(result);
            }
            ManagerCommand::Cancel {
                key,
                instance_id,
                response,
            } => {
                let result = match matching_session(&sessions, &key, instance_id) {
                    Ok(session) => {
                        for permission in session.inner.clear_permissions() {
                            process
                                .respond_cancelled(&session.inner, permission.rpc_id)
                                .await;
                        }
                        let session_id = session.record().session_id;
                        process
                            .notify_current(
                                &session.inner,
                                "session/cancel",
                                json!({"sessionId":session_id}),
                            )
                            .await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                let _ = response.send(result);
            }
            ManagerCommand::Close {
                key,
                instance_id,
                response,
            } => {
                let result = match matching_session(&sessions, &key, instance_id).cloned() {
                    Ok(session) => {
                        sessions.remove(&key);
                        remove_shared_session(&shared_sessions, &key, &session);
                        close_session(&process, &session).await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                let _ = response.send(result);
            }
            ManagerCommand::Permission {
                key,
                instance_id,
                request_id,
                option_id,
                response,
            } => {
                let result = match matching_session(&sessions, &key, instance_id) {
                    Ok(session) => match session
                        .inner
                        .validate_permission_option(&request_id, &option_id)
                        .and_then(|()| session.inner.take_permission(&request_id))
                    {
                        Ok(permission) => {
                            process
                                .respond_permission(&session.inner, permission, &option_id)
                                .await
                        }
                        Err(error) => Err(error),
                    },
                    Err(error) => Err(error),
                };
                let _ = response.send(result);
            }
            ManagerCommand::Reconfigure {
                cli_path,
                workspace_root,
                env,
            } => {
                if process.reconfigure(cli_path, workspace_root, env) {
                    process.disconnect_current().await;
                }
            }
            ManagerCommand::Shutdown => {
                shared_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                for (_, session) in sessions.drain() {
                    close_session(&process, &session).await;
                }
                for worker in workers {
                    worker.abort();
                }
                break;
            }
        }
    }
}

fn session_close_request(session_id: &str) -> (&'static str, Value) {
    ("session/close", json!({"sessionId":session_id}))
}

async fn close_session(process: &Arc<ProcessShared>, session: &Arc<KimiSession>) {
    let permissions = session.inner.clear_permissions();
    let session_id = session.record().session_id;
    process
        .notify_current(
            &session.inner,
            "session/cancel",
            json!({"sessionId":session_id}),
        )
        .await;
    for permission in permissions {
        process
            .respond_cancelled(&session.inner, permission.rpc_id)
            .await;
    }
    process.close_current(&session.inner, &session_id).await;
    process.unregister(&session.inner);
    session.inner.close();
}

async fn open_session(
    process: &Arc<ProcessShared>,
    key: &KimiKey,
    context: &PrContext,
    cwd: &Path,
    saved: Option<KimiSessionRecord>,
) -> Result<(Arc<KimiSession>, mpsc::Receiver<String>)> {
    let connection = process.ensure_connection().await?;
    let now = crate::db::now();
    let inner = match saved {
        Some(saved) => {
            let original_cwd = saved.cwd.clone();
            let inner = KimiSessionInner::new(KimiSessionRecord {
                repo: key.repo.clone(),
                number: key.number,
                session_id: saved.session_id,
                cwd: original_cwd.clone(),
                workspace_root: key.workspace_root.clone(),
                base_sha: context.base_sha.clone(),
                head_sha: context.head_sha.clone(),
                created_at: saved.created_at,
                updated_at: now,
            });
            process.register(&inner, connection.generation);
            let result = match process
                .request_on(
                    &connection,
                    "session/load",
                    json!({
                        "sessionId":inner.record_id(),
                        "cwd":original_cwd,
                        "mcpServers":[]
                    }),
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    process.unregister(&inner);
                    return Err(error);
                }
            };
            if let Some(session_id) = result["sessionId"].as_str() {
                process.unregister(&inner);
                inner.set_record_session(session_id.to_string(), &original_cwd);
                process.register(&inner, connection.generation);
            }
            inner
        }
        None => {
            let result = process
                .request_on(
                    &connection,
                    "session/new",
                    json!({"cwd":cwd,"mcpServers":[]}),
                )
                .await?;
            let session_id = result["sessionId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| anyhow!("Kimi ACP session/new returned no sessionId"))?
                .to_string();
            let inner = KimiSessionInner::new(KimiSessionRecord {
                repo: key.repo.clone(),
                number: key.number,
                session_id,
                cwd: cwd.to_path_buf(),
                workspace_root: key.workspace_root.clone(),
                base_sha: context.base_sha.clone(),
                head_sha: context.head_sha.clone(),
                created_at: now.clone(),
                updated_at: now,
            });
            process.register(&inner, connection.generation);
            inner
        }
    };
    inner.set_status(KimiSessionStatus::Ready, None);
    let (prompt_tx, prompt_rx) = mpsc::channel(PROMPT_QUEUE_CAPACITY);
    Ok((Arc::new(KimiSession { inner, prompt_tx }), prompt_rx))
}

fn spawn_session_worker(
    process: Arc<ProcessShared>,
    session: Arc<KimiSessionInner>,
    mut prompts: mpsc::Receiver<String>,
) -> JoinHandle<()> {
    let mut disconnected = process.disconnected.subscribe();
    tokio::spawn(async move {
        let mut recovered_generation = 0u64;
        loop {
            if session.closed.load(Ordering::Acquire) {
                break;
            }
            tokio::select! {
                prompt = prompts.recv() => {
                    let Some(text) = prompt else { break; };
                    if !session.begin_turn() || session.push_entry("user", text.clone()).is_none() {
                        break;
                    }
                    match run_prompt(&process, &session, text).await {
                        PromptOutcome::Completed(stop_reason) => {
                            session.finish_turn(&stop_reason, KimiSessionStatus::Ready, None);
                        }
                        PromptOutcome::Failed(error) => {
                            session.finish_turn("error", KimiSessionStatus::Error, Some(error));
                        }
                        PromptOutcome::Interrupted(disconnect) => {
                            if recovered_generation < disconnect.generation {
                                recovered_generation = disconnect.generation;
                                session.finish_turn(
                                    "interrupted",
                                    KimiSessionStatus::Recovering,
                                    Some(disconnect.reason.to_string()),
                                );
                                recover_session(&process, &session).await;
                            }
                        }
                        PromptOutcome::Closed => break,
                    }
                }
                event = disconnected.recv() => {
                    match event {
                        Ok(event) if recovered_generation < event.generation => {
                            recovered_generation = event.generation;
                            session.finish_turn(
                                "interrupted",
                                KimiSessionStatus::Recovering,
                                Some(event.reason.to_string()),
                            );
                            recover_session(&process, &session).await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            }
        }
    })
}

enum PromptOutcome {
    Completed(String),
    Failed(String),
    Interrupted(Disconnected),
    Closed,
}

async fn run_prompt(
    process: &Arc<ProcessShared>,
    session: &Arc<KimiSessionInner>,
    text: String,
) -> PromptOutcome {
    let connection = match process.ensure_connection().await {
        Ok(connection) => connection,
        Err(_) => {
            return PromptOutcome::Failed("Kimi ACP process could not be started".to_string());
        }
    };
    if session.needs_bind.load(Ordering::Acquire)
        || session.generation.load(Ordering::Acquire) != connection.generation
    {
        if let Err(error) = bind_existing_session(process, session, &connection).await {
            return PromptOutcome::Failed(error);
        }
    }
    let session_id = session.record_id();
    let request = connection.request(
        "session/prompt",
        json!({
            "sessionId":session_id,
            "prompt":[{"type":"text","text":text}]
        }),
    );
    tokio::pin!(request);
    let mut disconnected = process.disconnected.subscribe();
    loop {
        tokio::select! {
            result = &mut request => {
                return match result {
                    Ok(result) => PromptOutcome::Completed(
                        result["stopReason"].as_str().unwrap_or("end_turn").to_string()
                    ),
                    Err(_) if !connection.alive.load(Ordering::Acquire) => {
                        PromptOutcome::Interrupted(Disconnected {
                            generation: connection.generation,
                            reason: "Kimi ACP connection was interrupted",
                        })
                    }
                    Err(error) => PromptOutcome::Failed(error.to_string()),
                };
            }
            event = disconnected.recv() => {
                if let Ok(event) = event {
                    if event.generation == connection.generation {
                        return PromptOutcome::Interrupted(event);
                    }
                }
            }
            _ = session.close_notify.notified() => return PromptOutcome::Closed,
        }
    }
}

trait RecordId {
    fn record_id(&self) -> String;
}

impl RecordId for Arc<KimiSessionInner> {
    fn record_id(&self) -> String {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .record
            .session_id
            .clone()
    }
}

async fn recover_session(process: &Arc<ProcessShared>, session: &Arc<KimiSessionInner>) {
    if session.closed.load(Ordering::Acquire) {
        return;
    }
    if session.snapshot().status != KimiSessionStatus::Recovering {
        session.set_status(KimiSessionStatus::Recovering, None);
    }
    session.needs_bind.store(true, Ordering::Release);
    let _ = session.clear_permissions();
    let connection = match process.ensure_connection().await {
        Ok(connection) => connection,
        Err(_) => {
            if session.closed.load(Ordering::Acquire) {
                return;
            }
            session.clear_permissions();
            session.set_status(
                KimiSessionStatus::Error,
                Some("Kimi ACP process could not be restarted".to_string()),
            );
            return;
        }
    };
    if session.closed.load(Ordering::Acquire) {
        return;
    }
    let recovered = bind_existing_session(process, session, &connection).await;
    if session.closed.load(Ordering::Acquire) {
        return;
    }
    match recovered {
        Ok(()) => session.set_status(KimiSessionStatus::Ready, None),
        Err(_) => {
            session.clear_permissions();
            session.set_status(
                KimiSessionStatus::Error,
                Some("Kimi ACP session recovery failed".to_string()),
            );
        }
    }
}

async fn bind_existing_session(
    process: &Arc<ProcessShared>,
    session: &Arc<KimiSessionInner>,
    connection: &Arc<Connection>,
) -> std::result::Result<(), String> {
    if session.closed.load(Ordering::Acquire) {
        return Err("Kimi session is closed".to_string());
    }
    let (session_id, cwd, has_transcript) = {
        let state = session.state.read().unwrap_or_else(|e| e.into_inner());
        (
            state.record.session_id.clone(),
            state.record.cwd.clone(),
            !state.snapshot.entries.is_empty(),
        )
    };
    let previous_generation = session.generation.load(Ordering::Acquire);
    session.needs_bind.store(true, Ordering::Release);
    session
        .generation
        .store(connection.generation, Ordering::Release);
    let method = if has_transcript {
        "session/resume"
    } else {
        "session/load"
    };
    let result = match process
        .request_on(
            connection,
            method,
            json!({"sessionId":session_id,"cwd":cwd,"mcpServers":[]}),
        )
        .await
    {
        Ok(result) => result,
        Err(_) => {
            session
                .generation
                .store(previous_generation, Ordering::Release);
            return Err("Kimi ACP session recovery request failed".to_string());
        }
    };
    if session.closed.load(Ordering::Acquire) {
        session
            .generation
            .store(previous_generation, Ordering::Release);
        return Err("Kimi session is closed".to_string());
    }
    if let Some(new_id) = result["sessionId"].as_str() {
        process.unregister(session);
        session.set_record_session(new_id.to_string(), &session.record_cwd());
    }
    process.register(session, connection.generation);
    if session.closed.load(Ordering::Acquire) {
        process.unregister(session);
        session
            .generation
            .store(previous_generation, Ordering::Release);
        return Err("Kimi session is closed".to_string());
    }
    session.needs_bind.store(false, Ordering::Release);
    Ok(())
}

trait RecordCwd {
    fn record_cwd(&self) -> PathBuf;
}

impl RecordCwd for Arc<KimiSessionInner> {
    fn record_cwd(&self) -> PathBuf {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .record
            .cwd
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn fixture() -> Arc<KimiSessionInner> {
        KimiSessionInner::new(KimiSessionRecord {
            repo: "o/r".to_string(),
            number: 1,
            session_id: "session".to_string(),
            cwd: PathBuf::from("cwd"),
            workspace_root: PathBuf::from("workspace"),
            base_sha: "base".to_string(),
            head_sha: "head".to_string(),
            created_at: "created".to_string(),
            updated_at: "updated".to_string(),
        })
    }

    #[tokio::test]
    async fn responses_are_routed_out_of_order_and_bidirectional_ids_do_not_collide() {
        let mut pending = HashMap::new();
        let (one_tx, one_rx) = oneshot::channel();
        let (two_tx, two_rx) = oneshot::channel();
        pending.insert(7, one_tx);
        pending.insert(8, two_tx);
        take_response(&mut pending, 8)
            .unwrap()
            .send(Ok(json!("second")))
            .unwrap();
        let request = parse_incoming(json!({
            "jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{}
        }))
        .unwrap();
        assert!(matches!(request, IncomingMessage::Request { .. }));
        take_response(&mut pending, 7)
            .unwrap()
            .send(Ok(json!("first")))
            .unwrap();
        assert_eq!(one_rx.await.unwrap().unwrap(), json!("first"));
        assert_eq!(two_rx.await.unwrap().unwrap(), json!("second"));
    }

    #[test]
    fn chunks_update_canonical_entries_and_tool_json_is_bounded() {
        let session = fixture();
        session.apply_update(
            0,
            &json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hel"}
            }),
        );
        session.apply_update(
            0,
            &json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"lo"}
            }),
        );
        session.apply_update(
            0,
            &json!({
                "sessionUpdate":"tool_call","toolCallId":"tool-1","title":"Read",
                "rawInput":{"html":"<b>plain data</b>"}
            }),
        );
        session.apply_update(
            0,
            &json!({
                "sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"completed",
                "rawOutput":"ok"
            }),
        );
        let snapshot = session.snapshot();
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].kind, "assistant");
        assert_eq!(snapshot.entries[0].text, "hello");
        assert_eq!(snapshot.entries[1].id, "tool:tool-1");
        assert_eq!(snapshot.entries[1].status.as_deref(), Some("completed"));
        assert!(snapshot.entries[1].tool_call.is_some());
    }

    #[test]
    fn permission_is_first_response_wins_and_validates_options() {
        let session = fixture();
        session.add_permission(
            0,
            json!(9),
            &json!({
                "toolCall":{"toolCallId":"t"},
                "options":[{"optionId":"allow","name":"Allow"}]
            }),
        );
        assert!(
            session
                .validate_permission_option("j:9", "invalid")
                .is_err()
        );
        assert_eq!(session.snapshot().pending_permissions.len(), 1);
        let permission = session.take_permission("j:9").unwrap();
        assert_eq!(permission.public.options[0].option_id, "allow");
        assert!(session.take_permission("j:9").is_err());
        assert!(session.snapshot().pending_permissions.is_empty());
    }

    #[test]
    fn interrupted_turn_is_finished_without_replaying_its_user_entry() {
        let session = fixture();
        session.begin_turn();
        session.push_entry("user", "do not replay".to_string());
        session.finish_turn("interrupted", KimiSessionStatus::Recovering, None);
        session.set_status(KimiSessionStatus::Ready, None);
        let snapshot = session.snapshot();
        assert!(!snapshot.turn.active);
        assert_eq!(snapshot.turn.stop_reason.as_deref(), Some("interrupted"));
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].text, "do not replay");
    }

    #[tokio::test]
    async fn per_session_queues_are_serial_and_sessions_run_concurrently() {
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let (tx, mut rx) = mpsc::channel::<u64>(PROMPT_QUEUE_CAPACITY);
            let active = active.clone();
            let maximum = maximum.clone();
            workers.push(tokio::spawn(async move {
                let session_active = AtomicBool::new(false);
                while let Some(delay) = rx.recv().await {
                    assert!(!session_active.swap(true, Ordering::SeqCst));
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    maximum.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    session_active.store(false, Ordering::SeqCst);
                }
            }));
            for delay in [20, 5, 1] {
                tx.try_send(delay).unwrap();
            }
            drop(tx);
        }
        for worker in workers {
            worker.await.unwrap();
        }
        assert_eq!(maximum.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn key_normalizes_and_matches_workspace_identity() {
        let key = KimiKey::new("profile".to_string(), "o/r".to_string(), 7, Path::new("."));
        assert!(key.workspace_root.is_absolute());
        let absolute = std::path::absolute(Path::new(".")).unwrap();
        assert!(key.matches_workspace("profile", "o/r", 7, &absolute));
        assert!(!key.matches_workspace("profile", "o/r", 8, &absolute));
    }

    #[test]
    fn only_latest_open_request_can_replace_a_session() {
        let latest = SharedOpenRequests::default();
        let key = KimiKey::new("profile".into(), "o/r".into(), 7, Path::new("."));
        register_open_request(&latest, &key, 2);
        assert!(!open_is_latest(&latest, &key, 1));
        assert!(open_is_latest(&latest, &key, 2));
        register_open_request(&latest, &key, 3);
        register_open_request(&latest, &key, 2);
        assert!(!open_is_latest(&latest, &key, 2));
        assert!(open_is_latest(&latest, &key, 3));
        register_open_request(&latest, &key, 1);
        assert!(open_is_latest(&latest, &key, 3));
    }

    #[test]
    fn close_uses_acp_session_close_request() {
        let (method, params) = session_close_request("saved-session");
        assert_eq!(method, "session/close");
        assert_eq!(params, json!({"sessionId":"saved-session"}));
    }

    #[test]
    fn saved_load_replay_reaches_preregistered_session() {
        let process = ProcessShared::new(PathBuf::new(), PathBuf::new(), Vec::new());
        let session = fixture();
        process.register(&session, 42);
        let registered = process.find_session("session").unwrap();
        registered.apply_update(
            42,
            &json!({
                "sessionUpdate":"user_message_chunk",
                "content":{"type":"text","text":"saved question"}
            }),
        );
        registered.apply_update(
            42,
            &json!({
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"saved answer"}
            }),
        );
        let snapshot = session.snapshot();
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].kind, "user");
        assert_eq!(snapshot.entries[0].text, "saved question");
        assert_eq!(snapshot.entries[1].kind, "assistant");
        assert_eq!(snapshot.entries[1].text, "saved answer");
    }

    #[test]
    fn rpc_errors_keep_bounded_server_message() {
        let message = rpc_error_message(&json!({
            "code":-32000,"message":"authentication required"
        }));
        assert!(message.contains("-32000"));
        assert!(message.contains("authentication required"));
        let bounded = rpc_error_message(&json!({
            "code":-32000,"message":"x".repeat(MAX_RPC_ERROR_MESSAGE + 100)
        }));
        assert!(bounded.len() < MAX_RPC_ERROR_MESSAGE + 128);
    }

    #[test]
    fn unsupported_reverse_rpc_is_a_request_not_an_outgoing_response() {
        let parsed = parse_incoming(json!({
            "jsonrpc":"2.0","id":1,"method":"fs/read_text_file","params":{}
        }))
        .unwrap();
        assert!(matches!(parsed, IncomingMessage::Request { .. }));
    }

    #[test]
    fn instance_ids_are_monotonic_and_stale_commands_are_rejected() {
        let first = fixture();
        let second = fixture();
        assert!(second.instance_id > first.instance_id);
        let (prompt_tx, _receiver) = mpsc::channel(1);
        let session = Arc::new(KimiSession {
            inner: first,
            prompt_tx,
        });
        let key = KimiKey::new("p".into(), "o/r".into(), 1, Path::new("."));
        let sessions = HashMap::from([(key.clone(), session.clone())]);
        assert!(Arc::ptr_eq(
            matching_session(&sessions, &key, session.instance_id()).unwrap(),
            &session
        ));
        assert!(matching_session(&sessions, &key, session.instance_id() + 1).is_err());
    }

    #[tokio::test]
    async fn events_are_broadcast_in_mutation_order() {
        let session = fixture();
        let mut subscription = session.subscribe();
        session.add_permission(
            0,
            json!(9),
            &json!({
                "toolCall":{"toolCallId":"t"},
                "options":[{"optionId":"allow","name":"Allow"}]
            }),
        );
        session.take_permission("j:9").unwrap();
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            KimiEvent::PermissionAdded { .. }
        ));
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            KimiEvent::PermissionRemoved { .. }
        ));

        session.begin_turn();
        session.push_entry("user", "question".into());
        session.finish_turn("end_turn", KimiSessionStatus::Ready, None);
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            KimiEvent::Snapshot {
                snapshot: KimiSnapshot {
                    status: KimiSessionStatus::Running,
                    ..
                }
            }
        ));
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            KimiEvent::EntryUpdated { .. }
        ));
        assert!(matches!(
            subscription.events.recv().await.unwrap(),
            KimiEvent::Snapshot {
                snapshot: KimiSnapshot {
                    status: KimiSessionStatus::Ready,
                    ..
                }
            }
        ));
    }

    #[test]
    fn process_reconfigure_skips_equal_config_and_accepts_changes() {
        let process = ProcessShared::new(
            PathBuf::from("kimi-a"),
            PathBuf::from("workspace-a"),
            vec![("A".into(), "1".into())],
        );
        assert!(!process.reconfigure(
            PathBuf::from("kimi-a"),
            PathBuf::from("workspace-a"),
            vec![("A".into(), "1".into())],
        ));
        assert!(process.reconfigure(
            PathBuf::from("kimi-b"),
            PathBuf::from("workspace-b"),
            vec![("B".into(), "2".into())],
        ));
        let config = process.config.read().unwrap().clone();
        assert_eq!(config.cli_path, PathBuf::from("kimi-b"));
        assert_eq!(config.workspace_root, PathBuf::from("workspace-b"));
        assert_eq!(config.env, vec![("B".to_string(), "2".to_string())]);
    }

    #[test]
    fn closed_session_rejects_all_later_mutations() {
        let session = fixture();
        assert!(session.begin_turn());
        session.push_entry("user", "before close".into()).unwrap();
        session.close();
        let mut subscription = session.subscribe();

        assert!(!session.begin_turn());
        assert!(
            session
                .push_entry("assistant", "after close".into())
                .is_none()
        );
        session.apply_update(
            0,
            &json!({
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"after close"}
            }),
        );
        assert!(!session.add_permission(
            0,
            json!(99),
            &json!({
                "toolCall":{"toolCallId":"closed"},
                "options":[{"optionId":"allow","name":"Allow"}]
            }),
        ));
        session.set_record_session("replacement".into(), Path::new("other"));
        session.set_status(KimiSessionStatus::Ready, None);
        session.finish_turn("end_turn", KimiSessionStatus::Ready, None);
        assert!(session.take_permission("j:99").is_err());

        let snapshot = session.snapshot();
        assert_eq!(snapshot.status, KimiSessionStatus::Closed);
        assert!(!snapshot.turn.active);
        assert_eq!(snapshot.turn.stop_reason.as_deref(), Some("closed"));
        assert_eq!(snapshot.session_id, "session");
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].text, "before close");
        assert!(snapshot.pending_permissions.is_empty());
        assert!(matches!(
            subscription.events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(
            permission_cancelled_response(&json!(99))["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[tokio::test]
    async fn recovery_cannot_replace_closed_after_an_await() {
        let process = ProcessShared::new(
            PathBuf::from("__pr_desk_missing_kimi_for_test__"),
            PathBuf::new(),
            Vec::new(),
        );
        let gate = process.state.lock().await;
        let session = fixture();
        let recovering = tokio::spawn({
            let process = process.clone();
            let session = session.clone();
            async move { recover_session(&process, &session).await }
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while session.snapshot().status != KimiSessionStatus::Recovering {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        session.close();
        drop(gate);
        tokio::time::timeout(Duration::from_secs(5), recovering)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.snapshot().status, KimiSessionStatus::Closed);
        assert_eq!(
            session.snapshot().turn.stop_reason.as_deref(),
            Some("closed")
        );
    }

    #[test]
    #[ignore = "requires an installed, signed-in Kimi CLI and consumes model quota"]
    fn real_manager_runs_detached_sessions_concurrently_and_recovers_cold() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-acp-manager-{}-{unique}",
            std::process::id()
        ));
        let first_cwd = root.join("first");
        let second_cwd = root.join("second");
        std::fs::create_dir_all(&first_cwd).unwrap();
        std::fs::create_dir_all(&second_cwd).unwrap();
        let cli = std::env::var("PR_DESK_KIMI_CLI").unwrap_or_else(|_| "kimi".into());
        let manager = KimiManager::new(PathBuf::from(cli), root.clone(), Vec::new()).unwrap();
        let first_key = KimiKey::new("test".into(), "local/first".into(), 1, &root);
        let second_key = KimiKey::new("test".into(), "local/second".into(), 2, &root);
        let context = |repo: &str, number| PrContext {
            repo: repo.into(),
            number,
            base_sha: "base".into(),
            head_sha: "head".into(),
            ..Default::default()
        };
        let first = manager
            .open_session(
                first_key.clone(),
                context("local/first", 1),
                first_cwd.clone(),
                None,
                true,
            )
            .unwrap();
        let second = manager
            .open_session(
                second_key.clone(),
                context("local/second", 2),
                second_cwd.clone(),
                None,
                true,
            )
            .unwrap();
        let detached = first.subscribe();
        drop(detached.events);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (first_result, second_result) = tokio::join!(
                manager.prompt(
                    &first_key,
                    first.instance_id(),
                    "Do not use tools. Reply exactly A-OK.".into(),
                ),
                manager.prompt(
                    &second_key,
                    second.instance_id(),
                    "Do not use tools. Reply exactly B-OK.".into(),
                ),
            );
            first_result.unwrap();
            second_result.unwrap();
        });
        let wait_for_text = |session: &Arc<KimiSession>, expected: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            loop {
                let snapshot = session.snapshot();
                if !snapshot.turn.active
                    && snapshot
                        .entries
                        .iter()
                        .any(|entry| entry.kind == "assistant" && entry.text.contains(expected))
                {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out: {snapshot:?}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        wait_for_text(&first, "A-OK");
        wait_for_text(&second, "B-OK");
        let saved = first.record();
        let second_saved = second.record();
        manager.shutdown();

        let recovered = KimiManager::new(
            std::env::var("PR_DESK_KIMI_CLI")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("kimi")),
            root.clone(),
            Vec::new(),
        )
        .unwrap();
        let first = recovered
            .open_session(
                first_key.clone(),
                context("local/first", 1),
                first_cwd,
                Some(saved),
                false,
            )
            .unwrap();
        wait_for_text(&first, "A-OK");
        recovered
            .open_session(
                second_key.clone(),
                context("local/second", 2),
                second_cwd,
                Some(second_saved),
                false,
            )
            .unwrap();
        runtime
            .block_on(recovered.close(&first_key, first.instance_id()))
            .unwrap();
        assert!(recovered.lookup_session(&first_key).is_none());
        recovered.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }
}
