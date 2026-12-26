use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;
use tokio_util::bytes::BytesMut;
use tokio_util::codec::Decoder;

use super::lock;
use super::parser::oversized_frame_to_error;
use super::protocol::{AgentDriverError, JsonRpcMessage, JsonRpcNotification, StdioRunnerError};
use super::rpc_client::JsonRpcTransport;

const CHANNEL_CAPACITY: usize = 100;
const RAW_CHANNEL_CAPACITY: usize = 256;
const NOTIFICATION_CAPACITY: usize = 256;
const STDERR_BUFFER_LINES: usize = 256;
pub(super) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub(super) const SHRINK_BUF_CAPACITY: usize = 64 * 1024;
const OVERSIZED_HEAD_BYTES: usize = 4096;
const OVERSIZED_TAIL_BYTES: usize = 512;
const POST_EXIT_STDOUT_DRAIN: Duration = Duration::from_millis(50);
const POST_EXIT_STDERR_DRAIN: Duration = Duration::from_millis(80);

impl From<StdioRunnerError> for AgentDriverError {
    fn from(err: StdioRunnerError) -> Self {
        match err {
            StdioRunnerError::SpawnFailed(io_err) => Self::SpawnFailed(io_err.to_string()),
            StdioRunnerError::ProcessTerminated(msg) => Self::Terminated(msg),
            StdioRunnerError::Timeout => Self::Timeout,
            StdioRunnerError::CommunicationError(msg) => Self::Transport(msg),
        }
    }
}

impl From<AgentDriverError> for StdioRunnerError {
    fn from(err: AgentDriverError) -> Self {
        match err {
            AgentDriverError::SpawnFailed(msg) => Self::SpawnFailed(std::io::Error::other(msg)),
            AgentDriverError::Terminated(msg) => Self::ProcessTerminated(msg),
            AgentDriverError::Timeout => Self::Timeout,
            AgentDriverError::Transport(msg)
            | AgentDriverError::Protocol(msg)
            | AgentDriverError::Unsupported(msg) => Self::CommunicationError(msg),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct StdioProcessConfig {
    pub command: String,
    pub args: Vec<String>,
    pub current_dir: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

impl std::fmt::Debug for StdioProcessConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut env_map = std::collections::BTreeMap::new();
        for (k, _) in &self.env {
            env_map.insert(k, "[REDACTED]");
        }
        f.debug_struct("StdioProcessConfig")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("current_dir", &self.current_dir)
            .field("env", &env_map)
            .field("env_remove", &self.env_remove)
            .finish()
    }
}

impl StdioProcessConfig {
    pub fn new(
        command: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            command: command.into(),
            args: args.into_iter().map(Into::into).collect(),
            current_dir: None,
            env: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    pub fn with_current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    pub fn with_env(mut self, env: impl IntoIterator<Item = (String, String)>) -> Self {
        self.env.extend(env);
        self
    }

    pub fn without_env(mut self, key: impl Into<String>) -> Self {
        self.env_remove.push(key.into());
        self
    }
}

pub struct StdioProcessRunner {
    pid: Option<u32>,
    stdin_tx: Arc<Mutex<Option<mpsc::Sender<JsonRpcMessage>>>>,
    raw_rx: Arc<Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>>,
    splitter_started: Arc<AtomicBool>,
    notification_tx: Option<mpsc::Sender<JsonRpcNotification>>,
    stdout_tx: Option<mpsc::Sender<JsonRpcMessage>>,
    stdout_rx: Arc<Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>>,
    notification_rx: Option<mpsc::Receiver<JsonRpcNotification>>,
    stderr_lines: Arc<Mutex<VecDeque<String>>>,
    stderr_done: Arc<Notify>,
    stderr_finished: Arc<AtomicBool>,
    last_exit_status: Arc<Mutex<Option<std::process::ExitStatus>>>,
    child_exited: Arc<AtomicBool>,
    child_exit_notify: Arc<Notify>,
    child_exit_rx: tokio::sync::watch::Receiver<Option<Result<std::process::ExitStatus, String>>>,
    kill_requested: Arc<AtomicBool>,
    kill_notify: Arc<Notify>,
    terminated_claimed: AtomicBool,
    is_running_flag: Arc<AtomicBool>,
    task_handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
    exit_monitor_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

#[derive(Default)]
pub(super) struct LossyBoundedLineCodec {
    next_index: usize,
    discarding: bool,
    oversized_event: Option<(String, String)>,
}

impl LossyBoundedLineCodec {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn take_oversized_event(&mut self) -> Option<(String, String)> {
        self.oversized_event.take()
    }

    fn shrink_oversized_bytes(buf: &mut BytesMut) {
        if buf.capacity() > SHRINK_BUF_CAPACITY && buf.len() <= SHRINK_BUF_CAPACITY {
            let mut next = BytesMut::with_capacity(SHRINK_BUF_CAPACITY);
            next.extend_from_slice(buf);
            *buf = next;
        }
    }

    fn decode_frame(frame: &[u8]) -> String {
        String::from_utf8_lossy(frame)
            .trim_end_matches(['\r', '\n'])
            .to_string()
    }
}

impl Decoder for LossyBoundedLineCodec {
    type Item = String;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        loop {
            if self.discarding {
                if let Some(pos) = src.iter().position(|&b| b == b'\n') {
                    let _ = src.split_to(pos + 1);
                    self.discarding = false;
                    self.next_index = 0;
                    Self::shrink_oversized_bytes(src);
                    continue;
                }
                src.clear();
                self.next_index = 0;
                Self::shrink_oversized_bytes(src);
                return Ok(None);
            }

            if let Some(rel_pos) = src[self.next_index..].iter().position(|&b| b == b'\n') {
                let segment_len = self.next_index + rel_pos + 1;
                if segment_len > MAX_FRAME_BYTES {
                    tracing::warn!(
                        "dropping oversized stdio frame exceeding {MAX_FRAME_BYTES} bytes"
                    );
                    let head = Self::decode_frame(&src[..segment_len.min(OVERSIZED_HEAD_BYTES)]);
                    let tail_start = segment_len.saturating_sub(OVERSIZED_TAIL_BYTES);
                    let tail = Self::decode_frame(&src[tail_start..segment_len]);
                    self.oversized_event = Some((head, tail));
                    let _ = src.split_to(segment_len);
                    self.next_index = 0;
                    Self::shrink_oversized_bytes(src);
                    return Ok(None);
                }
                let frame = src.split_to(segment_len);
                self.next_index = 0;
                let line = Self::decode_frame(&frame);
                drop(frame);
                Self::shrink_oversized_bytes(src);
                return Ok(Some(line));
            }

            if src.len() > MAX_FRAME_BYTES {
                tracing::warn!("dropping oversized stdio frame exceeding {MAX_FRAME_BYTES} bytes");
                let head = Self::decode_frame(&src[..src.len().min(OVERSIZED_HEAD_BYTES)]);
                self.oversized_event = Some((head, String::new()));
                self.discarding = true;
                self.next_index = 0;
                src.clear();
                Self::shrink_oversized_bytes(src);
                return Ok(None);
            }

            self.next_index = src.len();
            return Ok(None);
        }
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if let Some(line) = self.decode(src)? {
            return Ok(Some(line));
        }
        if self.discarding || src.is_empty() {
            self.discarding = false;
            self.next_index = 0;
            src.clear();
            Self::shrink_oversized_bytes(src);
            return Ok(None);
        }
        let frame = src.split();
        self.next_index = 0;
        let line = Self::decode_frame(&frame);
        drop(frame);
        Self::shrink_oversized_bytes(src);
        Ok(Some(line))
    }
}

pub(super) enum ReadLineEvent {
    Line(String),
    OversizedFrame { head: String, tail: String },
}

pub(super) struct LossyLineReader<R> {
    reader: R,
    pub(super) buf: BytesMut,
    codec: LossyBoundedLineCodec,
    eof: bool,
}

impl<R: AsyncRead + Unpin> LossyLineReader<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            reader,
            buf: BytesMut::with_capacity(8 * 1024),
            codec: LossyBoundedLineCodec::new(),
            eof: false,
        }
    }

    pub(super) async fn next_event(&mut self) -> Option<ReadLineEvent> {
        loop {
            if let Some((head, tail)) = self.codec.take_oversized_event() {
                return Some(ReadLineEvent::OversizedFrame { head, tail });
            }
            if self.eof {
                let res = match self.codec.decode_eof(&mut self.buf) {
                    Ok(Some(line)) => Some(ReadLineEvent::Line(line)),
                    Ok(None) => self
                        .codec
                        .take_oversized_event()
                        .map(|(head, tail)| ReadLineEvent::OversizedFrame { head, tail }),
                    Err(err) => {
                        tracing::debug!("stdio line codec eof error: {err}");
                        None
                    }
                };
                return res;
            }
            match self.codec.decode(&mut self.buf) {
                Ok(Some(line)) => return Some(ReadLineEvent::Line(line)),
                Ok(None) => {
                    if let Some((head, tail)) = self.codec.take_oversized_event() {
                        return Some(ReadLineEvent::OversizedFrame { head, tail });
                    }
                }
                Err(err) => {
                    tracing::debug!("stdio line codec decode error: {err}");
                    return None;
                }
            }
            match self.reader.read_buf(&mut self.buf).await {
                Ok(0) => self.eof = true,
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!("stdio reader I/O error: {err}");
                    return None;
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn next_line(&mut self) -> Option<String> {
        loop {
            match self.next_event().await? {
                ReadLineEvent::Line(line) => return Some(line),
                ReadLineEvent::OversizedFrame { .. } => continue,
            }
        }
    }
}

#[cfg(unix)]
fn is_etxtbsy(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(26)
}

#[cfg(not(unix))]
fn is_etxtbsy(_err: &std::io::Error) -> bool {
    false
}

fn format_exit_status(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("exit status {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("signal {sig}");
        }
    }
    status.to_string()
}

async fn next_event_with_exit_drain<R: AsyncRead + Unpin>(
    reader: &mut LossyLineReader<R>,
    child_exited: &AtomicBool,
    child_exit_notify: &Notify,
    post_exit_drain: Duration,
    exit_deadline: &mut Option<tokio::time::Instant>,
) -> Option<ReadLineEvent> {
    loop {
        if let Some(deadline) = *exit_deadline {
            return tokio::time::timeout_at(deadline, reader.next_event())
                .await
                .unwrap_or(None);
        }
        if child_exited.load(Ordering::SeqCst) {
            *exit_deadline = Some(tokio::time::Instant::now() + post_exit_drain);
            continue;
        }
        let notified = child_exit_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if child_exited.load(Ordering::SeqCst) {
            *exit_deadline = Some(tokio::time::Instant::now() + post_exit_drain);
            continue;
        }
        tokio::select! {
            biased;
            ev = reader.next_event() => return ev,
            _ = notified => {
                *exit_deadline = Some(tokio::time::Instant::now() + post_exit_drain);
            }
        }
    }
}

impl StdioProcessRunner {
    pub async fn spawn(config: StdioProcessConfig) -> Result<Self, StdioRunnerError> {
        let mut cmd = Command::new(&config.command);
        cmd.args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(dir) = &config.current_dir {
            cmd.current_dir(dir);
        }
        for key in &config.env_remove {
            cmd.env_remove(key);
        }
        for (key, val) in &config.env {
            cmd.env(key, val);
        }

        // Linux multi-threaded processes can hit transient ETXTBSY (errno 26) when another thread
        // briefly holds a newly written executable fd across concurrent fork()/execve().
        let mut attempt = 0;
        let mut child = loop {
            attempt += 1;
            match cmd.spawn() {
                Ok(child) => break child,
                Err(err) if is_etxtbsy(&err) && attempt < 10 => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(err) => return Err(StdioRunnerError::SpawnFailed(err)),
            }
        };

        let pid = child.id();
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| StdioRunnerError::CommunicationError("stdin not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| StdioRunnerError::CommunicationError("stdout not piped".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| StdioRunnerError::CommunicationError("stderr not piped".into()))?;

        let (stdin_tx, mut stdin_rx) = mpsc::channel::<JsonRpcMessage>(CHANNEL_CAPACITY);
        let (raw_tx, raw_rx) = mpsc::channel::<JsonRpcMessage>(RAW_CHANNEL_CAPACITY);
        let (stdout_tx, stdout_rx) = mpsc::channel::<JsonRpcMessage>(CHANNEL_CAPACITY);
        let (notification_tx, notification_rx) =
            mpsc::channel::<JsonRpcNotification>(NOTIFICATION_CAPACITY);
        let is_running_flag = Arc::new(AtomicBool::new(true));
        let stderr_lines = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_BUFFER_LINES)));
        let stderr_done = Arc::new(Notify::new());
        let stderr_finished = Arc::new(AtomicBool::new(false));
        let last_exit_status = Arc::new(Mutex::new(None));
        let child_exited = Arc::new(AtomicBool::new(false));
        let child_exit_notify = Arc::new(Notify::new());
        let (exit_tx, child_exit_rx) =
            tokio::sync::watch::channel::<Option<Result<std::process::ExitStatus, String>>>(None);
        let kill_requested = Arc::new(AtomicBool::new(false));
        let kill_notify = Arc::new(Notify::new());

        // Child exit monitor: ensures dead direct child unblocks pipes even if a grandchild inherited fds.
        let exit_status_for_mon = Arc::clone(&last_exit_status);
        let running_for_mon = Arc::clone(&is_running_flag);
        let exited_for_mon = Arc::clone(&child_exited);
        let exit_notify_for_mon = Arc::clone(&child_exit_notify);
        let kill_req_for_mon = Arc::clone(&kill_requested);
        let kill_notify_for_mon = Arc::clone(&kill_notify);
        let exit_monitor_handle = tokio::spawn(async move {
            let result = if kill_req_for_mon.load(Ordering::SeqCst) {
                let _ = child.start_kill();
                child.wait().await
            } else {
                let notified = kill_notify_for_mon.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if kill_req_for_mon.load(Ordering::SeqCst) {
                    let _ = child.start_kill();
                    child.wait().await
                } else {
                    tokio::select! {
                        biased;
                        res = child.wait() => res,
                        _ = notified => {
                            if let Err(err) = child.start_kill() {
                                tracing::debug!("child start_kill failed: {err}");
                            }
                            child.wait().await
                        }
                    }
                }
            };
            let watch_val = match result {
                Ok(status) => {
                    *lock(&exit_status_for_mon) = Some(status);
                    Ok(status)
                }
                Err(err) => Err(err.to_string()),
            };
            running_for_mon.store(false, Ordering::SeqCst);
            exited_for_mon.store(true, Ordering::SeqCst);
            let _ = exit_tx.send(Some(watch_val));
            exit_notify_for_mon.notify_waiters();
        });

        // Writer: newline-delimited JSON-RPC 2.0 envelopes.
        let writer_handle = tokio::spawn(async move {
            while let Some(msg) = stdin_rx.recv().await {
                if !msg.has_valid_version() {
                    tracing::warn!("dropping outgoing frame without jsonrpc 2.0 version");
                    continue;
                }
                let mut bytes = match serde_json::to_vec(&msg) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        tracing::warn!("failed to serialize outgoing frame: {err}");
                        continue;
                    }
                };
                bytes.push(b'\n');
                if let Err(err) = stdin.write_all(&bytes).await {
                    tracing::debug!("stdio writer write error: {err}");
                    break;
                }
                if let Err(err) = stdin.flush().await {
                    tracing::debug!("stdio writer flush error: {err}");
                    break;
                }
            }
            drop(stdin);
        });

        // Reader: decode and validate frames in strict arrival order.
        let flag_clone = Arc::clone(&is_running_flag);
        let exited_for_reader = Arc::clone(&child_exited);
        let exit_notify_for_reader = Arc::clone(&child_exit_notify);
        let reader_handle = tokio::spawn(async move {
            let mut reader = LossyLineReader::new(stdout);
            let mut exit_deadline = None;
            while let Some(ev) = next_event_with_exit_drain(
                &mut reader,
                &exited_for_reader,
                &exit_notify_for_reader,
                POST_EXIT_STDOUT_DRAIN,
                &mut exit_deadline,
            )
            .await
            {
                let line = match ev {
                    ReadLineEvent::OversizedFrame { head, tail } => {
                        if let Some(err_msg) = oversized_frame_to_error(&head, &tail, MAX_FRAME_BYTES)
                        {
                            if raw_tx.send(err_msg).await.is_err() {
                                tracing::debug!("raw message receiver closed");
                                break;
                            }
                        }
                        continue;
                    }
                    ReadLineEvent::Line(line) => line,
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let msg = match serde_json::from_str::<JsonRpcMessage>(trimmed) {
                    Ok(msg) => msg,
                    Err(err) => {
                        tracing::debug!("rejecting undecodable frame: {err}");
                        continue;
                    }
                };
                if !msg.has_valid_version() {
                    tracing::debug!("rejecting frame with unsupported jsonrpc version");
                    continue;
                }
                if raw_tx.send(msg).await.is_err() {
                    tracing::debug!("raw message receiver closed");
                    break;
                }
            }
            flag_clone.store(false, Ordering::SeqCst);
        });

        // Stderr drain: never let the child block on a full OS pipe.
        let buffer = Arc::clone(&stderr_lines);
        let stderr_done_clone = Arc::clone(&stderr_done);
        let stderr_finished_clone = Arc::clone(&stderr_finished);
        let exited_for_stderr = Arc::clone(&child_exited);
        let exit_notify_for_stderr = Arc::clone(&child_exit_notify);
        let stderr_handle = tokio::spawn(async move {
            let mut reader = LossyLineReader::new(stderr);
            let mut exit_deadline = None;
            while let Some(ev) = next_event_with_exit_drain(
                &mut reader,
                &exited_for_stderr,
                &exit_notify_for_stderr,
                POST_EXIT_STDERR_DRAIN,
                &mut exit_deadline,
            )
            .await
            {
                let ReadLineEvent::Line(line) = ev else {
                    continue;
                };
                tracing::debug!(target: "grein_acp::stderr", "{line}");
                let mut guard = lock(&buffer);
                if guard.len() >= STDERR_BUFFER_LINES {
                    guard.pop_front();
                }
                guard.push_back(line);
            }
            stderr_finished_clone.store(true, Ordering::SeqCst);
            stderr_done_clone.notify_waiters();
        });

        Ok(Self {
            pid,
            stdin_tx: Arc::new(Mutex::new(Some(stdin_tx))),
            raw_rx: Arc::new(Mutex::new(Some(raw_rx))),
            splitter_started: Arc::new(AtomicBool::new(false)),
            notification_tx: Some(notification_tx),
            stdout_tx: Some(stdout_tx),
            stdout_rx: Arc::new(Mutex::new(Some(stdout_rx))),
            notification_rx: Some(notification_rx),
            stderr_lines,
            stderr_done,
            stderr_finished,
            last_exit_status,
            child_exited,
            child_exit_notify,
            child_exit_rx,
            kill_requested,
            kill_notify,
            terminated_claimed: AtomicBool::new(false),
            is_running_flag,
            task_handles: Arc::new(Mutex::new(vec![
                writer_handle,
                reader_handle,
                stderr_handle,
            ])),
            exit_monitor_handle: Arc::new(Mutex::new(Some(exit_monitor_handle))),
        })
    }

    fn ensure_splitter_started(&mut self) {
        if self.splitter_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(mut raw_rx) = lock(&self.raw_rx).take() else {
            return;
        };
        let Some(notification_tx) = self.notification_tx.take() else {
            return;
        };
        let Some(stdout_tx) = self.stdout_tx.take() else {
            return;
        };
        let splitter_handle = tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    biased;
                    _ = stdout_tx.closed() => {
                        tracing::debug!("message receiver closed");
                        break;
                    }
                    maybe_msg = raw_rx.recv() => {
                        match maybe_msg {
                            Some(msg) => msg,
                            None => break,
                        }
                    }
                };
                match msg {
                    JsonRpcMessage::Notification(notification) => {
                        if let Err(err) = notification_tx.try_send(notification) {
                            tracing::debug!("notification not delivered: {err}");
                        }
                    }
                    other => {
                        if stdout_tx.send(other).await.is_err() {
                            tracing::debug!("message receiver closed");
                            break;
                        }
                    }
                }
            }
        });
        lock(&self.task_handles).push(splitter_handle);
    }

    pub(super) fn abort_tasks(&self) {
        for handle in lock(&self.task_handles).drain(..) {
            handle.abort();
        }
        if let Some(handle) = lock(&self.exit_monitor_handle).take() {
            handle.abort();
        }
    }

    pub(super) fn take_raw_rx(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>> {
        self.splitter_started.store(true, Ordering::SeqCst);
        self.notification_tx.take();
        self.stdout_tx.take();
        lock(&self.raw_rx).take()
    }

    pub fn is_running(&self) -> bool {
        self.is_running_flag.load(Ordering::SeqCst) && !self.child_exited.load(Ordering::SeqCst)
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Most recent stderr lines captured from the child (bounded).
    pub fn recent_stderr(&self) -> Vec<String> {
        lock(&self.stderr_lines).iter().cloned().collect()
    }

    pub async fn wait_for_stderr_briefly(&self, timeout: Duration) {
        if self.stderr_finished.load(Ordering::SeqCst) {
            return;
        }
        let notified = self.stderr_done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.stderr_finished.load(Ordering::SeqCst) {
            return;
        }
        let _ = tokio::time::timeout(timeout, notified).await;
    }

    pub(super) async fn harvest_exit_status_briefly(&self, max_wait: Duration) {
        if self.child_exited.load(Ordering::SeqCst) {
            return;
        }
        let notified = self.child_exit_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.child_exited.load(Ordering::SeqCst) {
            return;
        }
        let _ = tokio::time::timeout(max_wait, notified).await;
    }

    pub fn exit_status_summary(&self) -> Option<String> {
        lock(&self.last_exit_status).map(format_exit_status)
    }

    /// Takes the notification stream; available once.
    pub fn take_notification_rx(&mut self) -> Option<mpsc::Receiver<JsonRpcNotification>> {
        self.ensure_splitter_started();
        self.notification_rx.take()
    }

    /// Takes the non-notification message stream (responses, errors, requests); available once.
    pub fn take_message_rx(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>> {
        self.ensure_splitter_started();
        lock(&self.stdout_rx).take()
    }

    /// Clones the outgoing sender while the process input is still open.
    pub fn sender(&self) -> Option<mpsc::Sender<JsonRpcMessage>> {
        lock(&self.stdin_tx).clone()
    }

    pub async fn terminate(
        &self,
        timeout_dur: Duration,
    ) -> Result<std::process::ExitStatus, StdioRunnerError> {
        if self.terminated_claimed.swap(true, Ordering::SeqCst) {
            self.abort_tasks();
            return Err(StdioRunnerError::ProcessTerminated(
                "Subprocess already terminated or claimed".into(),
            ));
        }
        lock(&self.stdin_tx).take();

        let mut exit_rx = self.child_exit_rx.clone();
        let initial = exit_rx.borrow().clone();
        let wait_result = if let Some(res) = initial {
            res
        } else {
            let timed = tokio::time::timeout(timeout_dur, exit_rx.wait_for(|v| v.is_some()))
                .await
                .map(|res| res.map(|guard| guard.clone()));
            match timed {
                Ok(Ok(Some(res))) => res,
                Ok(Ok(None)) => Err("child exit state missing".into()),
                Ok(Err(_)) => Err("exit monitor stopped unexpectedly".into()),
                Err(_) => {
                    self.kill_requested.store(true, Ordering::SeqCst);
                    self.kill_notify.notify_one();
                    match exit_rx.wait_for(|v| v.is_some()).await {
                        Ok(guard) => guard
                            .clone()
                            .unwrap_or_else(|| Err("child exit state missing".into())),
                        Err(_) => Err("exit monitor stopped unexpectedly".into()),
                    }
                }
            }
        };

        self.is_running_flag.store(false, Ordering::SeqCst);
        self.abort_tasks();
        match wait_result {
            Ok(status) => Ok(status),
            Err(err) => Err(StdioRunnerError::SpawnFailed(std::io::Error::other(err))),
        }
    }

    /// Consumes the runner returning the raw sender and message receiver.
    /// If either was already claimed, a closed channel half is returned instead.
    /// Notifications are not part of this stream; use `take_notification_rx` first.
    pub fn into_channels(
        mut self,
    ) -> (mpsc::Sender<JsonRpcMessage>, mpsc::Receiver<JsonRpcMessage>) {
        self.ensure_splitter_started();
        self.terminated_claimed.store(true, Ordering::SeqCst);
        let handles: Vec<JoinHandle<()>> = lock(&self.task_handles).drain(..).collect();
        let exit_monitor_handle = lock(&self.exit_monitor_handle).take();
        let stdin_tx = lock(&self.stdin_tx)
            .take()
            .unwrap_or_else(|| mpsc::channel(1).0);
        let stdout_rx = lock(&self.stdout_rx)
            .take()
            .unwrap_or_else(|| mpsc::channel(1).1);
        let mut exit_rx = self.child_exit_rx.clone();
        let kill_requested = Arc::clone(&self.kill_requested);
        let kill_notify = Arc::clone(&self.kill_notify);

        let mut iter = handles.into_iter();
        let writer_handle = iter.next();
        let reader_handle = iter.next();
        let stderr_handle = iter.next();
        let splitter_handle = iter.next();
        let remaining: Vec<_> = iter.collect();
        tokio::spawn(async move {
            let channels_closed = async {
                if let Some(h) = writer_handle {
                    let _ = h.await;
                }
                if let Some(h) = splitter_handle {
                    let _ = h.await;
                }
            };
            let child_done = async {
                let _ = exit_rx.wait_for(|v| v.is_some()).await;
            };
            tokio::select! {
                _ = child_done => {}
                _ = channels_closed => {
                    kill_requested.store(true, Ordering::SeqCst);
                    kill_notify.notify_one();
                    if let Some(h) = exit_monitor_handle {
                        let _ = h.await;
                    }
                    for h in [reader_handle, stderr_handle].into_iter().flatten().chain(remaining) {
                        h.abort();
                    }
                }
            }
        });
        (stdin_tx, stdout_rx)
    }
}

impl Drop for StdioProcessRunner {
    fn drop(&mut self) {
        self.abort_tasks();
    }
}

#[async_trait]
impl JsonRpcTransport for StdioProcessRunner {
    fn sender(&self) -> Option<mpsc::Sender<JsonRpcMessage>> {
        StdioProcessRunner::sender(self)
    }

    fn take_incoming(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>> {
        self.take_raw_rx()
    }

    fn is_running(&self) -> bool {
        StdioProcessRunner::is_running(self)
    }

    fn recent_stderr(&self) -> Vec<String> {
        StdioProcessRunner::recent_stderr(self)
    }

    fn exit_status_summary(&self) -> Option<String> {
        StdioProcessRunner::exit_status_summary(self)
    }

    async fn wait_for_stderr_briefly(&self, timeout: Duration) {
        StdioProcessRunner::wait_for_stderr_briefly(self, timeout).await;
    }

    async fn harvest_exit_status_briefly(&self, max_wait: Duration) {
        StdioProcessRunner::harvest_exit_status_briefly(self, max_wait).await;
    }

    async fn terminate(&self, timeout_dur: Duration) -> Result<(), StdioRunnerError> {
        StdioProcessRunner::terminate(self, timeout_dur)
            .await
            .map(|_| ())
    }

    fn abort_tasks(&self) {
        StdioProcessRunner::abort_tasks(self);
    }
}

#[cfg(test)]
mod tests {
    use super::{is_etxtbsy, StdioProcessConfig, StdioProcessRunner};
    use std::time::Duration;
    use tokio::time::timeout;

    #[cfg(unix)]
    #[test]
    fn is_etxtbsy_matches_errno_26_and_rejects_enoent() {
        assert!(is_etxtbsy(&std::io::Error::from_raw_os_error(26)));
        assert!(!is_etxtbsy(&std::io::Error::from_raw_os_error(2)));
    }

    #[cfg(target_os = "linux")]
    fn is_pid_dead(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Ok(stat) => stat
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            Err(_) => false,
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn is_pid_dead(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .is_ok_and(|o| !o.status.success())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_and_drop_abort_background_task_handles() {
        let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("sleep", ["60"]))
            .await
            .expect("spawn sleep");
        runner
            .terminate(Duration::from_millis(50))
            .await
            .expect("terminate");
        assert!(
            super::lock(&runner.task_handles).is_empty(),
            "terminate() must abort and drain task_handles"
        );

        let runner2 = StdioProcessRunner::spawn(StdioProcessConfig::new("sleep", ["60"]))
            .await
            .expect("spawn sleep 2");
        let handles_ref = std::sync::Arc::clone(&runner2.task_handles);
        drop(runner2);
        assert!(
            super::lock(&handles_ref).is_empty(),
            "Drop must abort and drain task_handles"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn into_channels_kills_and_reaps_child_when_channels_dropped() {
        let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("sleep", ["60"]))
            .await
            .expect("spawn sleep");
        let pid = runner.pid().expect("pid");
        let (tx, rx) = runner.into_channels();
        drop(tx);
        drop(rx);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !is_pid_dead(pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            is_pid_dead(pid),
            "into_channels child {pid} must be killed/reaped after both channels drop"
        );
    }

    #[tokio::test]
    async fn splitter_exits_when_stdout_rx_is_dropped() {
        let mut runner = StdioProcessRunner::spawn(StdioProcessConfig::new("sleep", ["60"]))
            .await
            .expect("spawn sleep");
        let rx = runner.take_message_rx().expect("stdout_rx");
        drop(rx);

        let splitter = super::lock(&runner.task_handles)
            .pop()
            .expect("splitter handle");
        timeout(Duration::from_secs(2), splitter)
            .await
            .expect("splitter must exit promptly when stdout_rx drops")
            .expect("splitter join ok");
    }
}
