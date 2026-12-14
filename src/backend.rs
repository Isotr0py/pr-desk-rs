use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use tokio::sync::mpsc::UnboundedSender;

use crate::remote::{self, RemoteOptions};
use crate::state::{App, Cmd, Msg};
use crate::worker;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    Local,
    Remote,
}

pub(crate) struct SessionHandle {
    pub cmd_tx: UnboundedSender<Cmd>,
    pub join: Option<JoinHandle<()>>,
    target_id: u64,
}

impl SessionHandle {
    pub fn new(cmd_tx: UnboundedSender<Cmd>, join: JoinHandle<()>, target_id: u64) -> Self {
        Self {
            cmd_tx,
            join: Some(join),
            target_id,
        }
    }

    fn shutdown(&mut self) {
        clear_command_target(self.target_id);
        worker::clear_message_target(self.target_id);
        let _ = self.cmd_tx.send(Cmd::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) enum BackendSession {
    Local(SessionHandle),
    Remote(SessionHandle),
}

impl BackendSession {
    pub fn local(
        app: Arc<Mutex<App>>,
        msg_tx: mpsc::Sender<Msg>,
        ctx: egui::Context,
        cfg_path: std::path::PathBuf,
    ) -> Self {
        let session = Self::local_candidate(app, msg_tx.clone(), ctx.clone(), cfg_path);
        session.activate(msg_tx, ctx);
        session
    }

    pub fn local_candidate(
        app: Arc<Mutex<App>>,
        msg_tx: mpsc::Sender<Msg>,
        ctx: egui::Context,
        cfg_path: std::path::PathBuf,
    ) -> Self {
        let target_id = next_target_id();
        let (cmd_tx, join) = worker::spawn_with_target(app, msg_tx, ctx, cfg_path, target_id);
        Self::Local(SessionHandle::new(cmd_tx, join, target_id))
    }

    pub fn remote(
        app: Arc<Mutex<App>>,
        msg_tx: mpsc::Sender<Msg>,
        ctx: egui::Context,
        options: RemoteOptions,
    ) -> anyhow::Result<Self> {
        let target_id = next_target_id();
        let (cmd_tx, join) = remote::spawn(app, msg_tx.clone(), ctx.clone(), options, target_id)?;
        let session = Self::Remote(SessionHandle::new(cmd_tx, join, target_id));
        session.activate(msg_tx, ctx);
        Ok(session)
    }

    pub fn remote_candidate(
        app: Arc<Mutex<App>>,
        msg_tx: mpsc::Sender<Msg>,
        ctx: egui::Context,
        options: RemoteOptions,
    ) -> anyhow::Result<Self> {
        let target_id = next_target_id();
        let (cmd_tx, join) = remote::spawn_candidate(app, msg_tx, ctx, options, target_id)?;
        Ok(Self::Remote(SessionHandle::new(cmd_tx, join, target_id)))
    }

    pub fn activate(&self, msg_tx: mpsc::Sender<Msg>, ctx: egui::Context) {
        let session = match self {
            Self::Local(session) | Self::Remote(session) => session,
        };
        register_command_target(session.target_id, session.cmd_tx.clone());
        worker::register_message_target_with_id(msg_tx, Some(ctx), session.target_id);
    }

    pub fn kind(&self) -> BackendKind {
        match self {
            Self::Local(_) => BackendKind::Local,
            Self::Remote(_) => BackendKind::Remote,
        }
    }

    pub fn cmd_tx(&self) -> UnboundedSender<Cmd> {
        match self {
            Self::Local(session) | Self::Remote(session) => session.cmd_tx.clone(),
        }
    }

    pub fn shutdown(&mut self) {
        match self {
            Self::Local(session) | Self::Remote(session) => session.shutdown(),
        }
    }
}

struct CommandTarget {
    id: u64,
    tx: UnboundedSender<Cmd>,
}

static NEXT_TARGET: AtomicU64 = AtomicU64::new(1);
static COMMAND_TARGET: RwLock<Option<CommandTarget>> = RwLock::new(None);

fn next_target_id() -> u64 {
    NEXT_TARGET.fetch_add(1, Ordering::Relaxed)
}

fn register_command_target(id: u64, tx: UnboundedSender<Cmd>) {
    *COMMAND_TARGET.write().unwrap_or_else(|e| e.into_inner()) = Some(CommandTarget { id, tx });
}

fn clear_command_target(id: u64) {
    let mut target = COMMAND_TARGET.write().unwrap_or_else(|e| e.into_inner());
    if target.as_ref().is_some_and(|target| target.id == id) {
        *target = None;
    }
}

pub fn send_command(cmd: Cmd) {
    let target = COMMAND_TARGET
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|target| (target.id, target.tx.clone()));
    match target {
        Some((id, tx)) => {
            if tx.send(cmd).is_err() {
                clear_command_target(id);
                worker::send_msg(Msg::Status(
                    "Backend session is not running; command was not executed".into(),
                ));
            }
        }
        None => worker::send_msg(Msg::Status(
            "Backend session is not ready; command was not executed".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_candidate_does_not_replace_or_clear_current_command_target() {
        let current_id = next_target_id();
        let (current_tx, mut current_rx) = tokio::sync::mpsc::unbounded_channel();
        register_command_target(current_id, current_tx);
        let candidate_id = next_target_id();
        let (candidate_tx, mut candidate_rx) = tokio::sync::mpsc::unbounded_channel();
        let candidate = SessionHandle::new(candidate_tx, std::thread::spawn(|| {}), candidate_id);

        send_command(Cmd::ClearTombstones);
        assert!(matches!(current_rx.try_recv(), Ok(Cmd::ClearTombstones)));
        assert!(candidate_rx.try_recv().is_err());
        drop(candidate);

        send_command(Cmd::ClearTombstones);
        assert!(matches!(current_rx.try_recv(), Ok(Cmd::ClearTombstones)));
        clear_command_target(current_id);
    }
}
