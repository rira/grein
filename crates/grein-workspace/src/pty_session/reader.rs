#[cfg(unix)]
use std::collections::VecDeque;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(unix)]
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::scanner::{ScannerEvent, TerminalScanner};
use super::state::PtyState;
#[cfg(unix)]
use super::unix::{try_write_to_fd, ChildProcess, POLL_TIMEOUT_MS};

const SYNC_OUTPUT_TIMEOUT: Duration = Duration::from_millis(150);

#[cfg(unix)]
const READ_CHUNK_SIZE: usize = 4096;
#[cfg(unix)]
const MAX_BATCH_BYTES: usize = 65536;
#[cfg(unix)]
const MAX_PENDING_REPLY_BYTES: usize = 4096;
pub(super) const DA1_REPLY: &[u8] = b"\x1b[?62;c";
pub(super) const DA2_REPLY: &[u8] = b"\x1b[>0;10;1c";
pub(super) const OSC10_FG_REPLY: &[u8] = b"\x1b]10;rgb:e5e5/e5e5/e5e5\x1b\\";
pub(super) const OSC11_BG_REPLY: &[u8] = b"\x1b]11;rgb:0000/0000/0000\x1b\\";

#[cfg(unix)]
pub(super) struct PtyReaderContext {
    pub(super) master: Arc<OwnedFd>,
    pub(super) write_lock: Arc<Mutex<()>>,
    pub(super) state: Arc<Mutex<PtyState>>,
    pub(super) child: Arc<Mutex<ChildProcess>>,
    pub(super) shutdown: Arc<AtomicBool>,
    pub(super) exited: Arc<AtomicBool>,
    pub(super) on_update: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
pub(super) struct SyncOutputState {
    active: bool,
    started: Option<Instant>,
    pending_update: bool,
}

impl SyncOutputState {
    #[cfg(test)]
    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    fn on_start(&mut self, now: Instant) {
        if !self.active {
            self.active = true;
            self.started = Some(now);
        }
    }

    fn on_end(&mut self) -> bool {
        self.active = false;
        self.started = None;
        true
    }

    #[cfg(unix)]
    fn poll_timeout_ms(&self, default_ms: i32, now: Instant) -> i32 {
        if !self.active {
            return default_ms;
        }
        let elapsed = self
            .started
            .map_or(SYNC_OUTPUT_TIMEOUT, |s| now.saturating_duration_since(s));
        let remaining = SYNC_OUTPUT_TIMEOUT.saturating_sub(elapsed);
        let ms = i32::try_from(remaining.as_millis())
            .unwrap_or(default_ms)
            .max(1);
        ms.min(default_ms)
    }

    pub(super) fn flush_if_timed_out(
        &mut self,
        on_update: &Arc<dyn Fn() + Send + Sync>,
        now: Instant,
    ) -> bool {
        if self.active
            && self
                .started
                .is_some_and(|s| now.saturating_duration_since(s) >= SYNC_OUTPUT_TIMEOUT)
        {
            self.active = false;
            self.started = None;
            self.pending_update = false;
            on_update();
            return true;
        }
        false
    }

    fn finish_batch(&mut self, saw_sync_end: bool, now: Instant) -> bool {
        let timed_out = self.active
            && self
                .started
                .is_some_and(|s| now.saturating_duration_since(s) >= SYNC_OUTPUT_TIMEOUT);
        if timed_out {
            self.active = false;
            self.started = None;
        }
        if !self.active || saw_sync_end || timed_out {
            self.pending_update = false;
            true
        } else {
            self.pending_update = true;
            false
        }
    }

    #[cfg(unix)]
    fn flush_pending_on_eof(&mut self, on_update: &Arc<dyn Fn() + Send + Sync>) {
        if self.pending_update || self.active {
            self.active = false;
            self.started = None;
            self.pending_update = false;
            on_update();
        }
    }
}

#[cfg(unix)]
pub(super) fn spawn_reader_thread(
    ctx: PtyReaderContext,
    wake_read: OwnedFd,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("grein-pty-reader".to_string())
        .spawn(move || {
            let mut scanner = TerminalScanner::default();
            let mut sync = SyncOutputState::default();
            let mut pending_replies = VecDeque::new();
            let mut read_buf = [0u8; READ_CHUNK_SIZE];
            let mut batch = Vec::with_capacity(READ_CHUNK_SIZE);

            loop {
                if ctx.shutdown.load(Ordering::Acquire) {
                    break;
                }

                let mut fds = [
                    libc::pollfd {
                        fd: ctx.master.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_read.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];

                let poll_timeout = sync.poll_timeout_ms(POLL_TIMEOUT_MS, Instant::now());
                // SAFETY: `fds` contains 2 initialized `libc::pollfd` entries matching `nfds = 2`
                // and both `ctx.master` and `wake_read` are live `OwnedFd`s.
                let prc = unsafe { libc::poll(fds.as_mut_ptr(), 2, poll_timeout) };
                if prc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }

                if (fds[1].revents
                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
                    != 0
                    || ctx.shutdown.load(Ordering::Acquire)
                {
                    break;
                }

                let mut hit_eof = false;
                if (fds[0].revents & libc::POLLIN) != 0 {
                    batch.clear();
                    while batch.len() < MAX_BATCH_BYTES {
                        // SAFETY: `ctx.master` is a live `OwnedFd` and `read_buf` is a writable
                        // stack buffer of length `read_buf.len()`; returned `n > 0` is sliced
                        // strictly within `..n as usize`.
                        let n = unsafe {
                            libc::read(
                                ctx.master.as_raw_fd(),
                                read_buf.as_mut_ptr().cast(),
                                read_buf.len(),
                            )
                        };
                        if n > 0 {
                            batch.extend_from_slice(&read_buf[..n as usize]);
                            continue;
                        }
                        if n == 0 {
                            hit_eof = true;
                            break;
                        }
                        let err = io::Error::last_os_error();
                        match err.kind() {
                            io::ErrorKind::Interrupted => continue,
                            io::ErrorKind::WouldBlock => break,
                            _ => {
                                hit_eof = true;
                                break;
                            }
                        }
                    }

                    if !batch.is_empty() {
                        process_pty_chunk(
                            &ctx,
                            &batch,
                            &mut scanner,
                            &mut sync,
                            &mut pending_replies,
                        );
                    }
                }

                drain_pending_replies(&ctx, &mut pending_replies);
                sync.flush_if_timed_out(&ctx.on_update, Instant::now());

                if (fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                    && (fds[0].revents & libc::POLLIN) == 0
                {
                    hit_eof = true;
                }

                if hit_eof {
                    ctx.exited.store(true, Ordering::Release);
                    sync.flush_pending_on_eof(&ctx.on_update);
                    reap_child_on_eof(&ctx);
                    break;
                }

                if prc == 0 {
                    if ctx.shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let maybe_exit = {
                        let mut child_guard =
                            ctx.child.lock().unwrap_or_else(PoisonError::into_inner);
                        child_guard.exited_status_nowait()
                    };
                    if let Some(exit_code) = maybe_exit {
                        ctx.exited.store(true, Ordering::Release);
                        mark_exited(&ctx.state, true, exit_code, &ctx.on_update);
                    }
                }
            }
        })
}

fn handle_scanner_event(
    event: ScannerEvent,
    screen: &vt100::Screen,
    responses: &mut Vec<Vec<u8>>,
    current_cwd: &mut Option<String>,
) {
    match event {
        ScannerEvent::DeviceStatus => responses.push(b"\x1b[0n".to_vec()),
        ScannerEvent::CursorPosition => {
            let (row, col) = screen.cursor_position();
            responses.push(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
        }
        ScannerEvent::DecCursorPosition => {
            let (row, col) = screen.cursor_position();
            responses.push(format!("\x1b[?{};{}R", row + 1, col + 1).into_bytes());
        }
        ScannerEvent::PrimaryDeviceAttributes => responses.push(DA1_REPLY.to_vec()),
        ScannerEvent::SecondaryDeviceAttributes => responses.push(DA2_REPLY.to_vec()),
        ScannerEvent::OscForegroundColorQuery => responses.push(OSC10_FG_REPLY.to_vec()),
        ScannerEvent::OscBackgroundColorQuery => responses.push(OSC11_BG_REPLY.to_vec()),
        ScannerEvent::OscCwd(cwd) => *current_cwd = Some(cwd),
        ScannerEvent::ScrollRegion { .. }
        | ScannerEvent::ScrollUp(_)
        | ScannerEvent::Reset
        | ScannerEvent::Compat(_) => {}
    }
}

#[cfg(test)]
pub(super) fn process_pty_bytes(
    data: &[u8],
    scanner: &mut TerminalScanner,
    guard: &mut PtyState,
    responses: &mut Vec<Vec<u8>>,
) {
    let mut sync = SyncOutputState::default();
    let _ = process_pty_bytes_with_sync(data, scanner, guard, responses, &mut sync, Instant::now());
}

fn process_pty_bytes_with_sync(
    data: &[u8],
    scanner: &mut TerminalScanner,
    guard: &mut PtyState,
    responses: &mut Vec<Vec<u8>>,
    sync: &mut SyncOutputState,
    now: Instant,
) -> bool {
    let mut saw_sync_end = false;
    let mut updated_cwd = None;
    let (vt, mut sink) = guard.scrollback_sink();
    vt.process_bytes(
        data,
        scanner,
        &mut sink,
        &mut |ev, screen| handle_scanner_event(ev, screen, responses, &mut updated_cwd),
        &mut |active| {
            if active {
                sync.on_start(now);
            } else if sync.on_end() {
                saw_sync_end = true;
            }
        },
    );
    if updated_cwd.is_some() {
        guard.current_cwd = updated_cwd;
    }
    saw_sync_end
}

#[cfg(test)]
pub(super) fn process_pty_batch_with_sync(
    data: &[u8],
    scanner: &mut TerminalScanner,
    guard: &mut PtyState,
    sync: &mut SyncOutputState,
    responses: &mut Vec<Vec<u8>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
    now: Instant,
) {
    let saw_sync_end = process_pty_bytes_with_sync(data, scanner, guard, responses, sync, now);
    if sync.finish_batch(saw_sync_end, now) {
        on_update();
    }
}

#[cfg(unix)]
fn enqueue_reply_bytes(pending_replies: &mut VecDeque<u8>, bytes: &[u8]) {
    if bytes.is_empty()
        || pending_replies.len().saturating_add(bytes.len()) > MAX_PENDING_REPLY_BYTES
    {
        return;
    }
    pending_replies.extend(bytes.iter().copied());
}

#[cfg(unix)]
pub(super) fn drain_pending_replies(ctx: &PtyReaderContext, pending_replies: &mut VecDeque<u8>) {
    if pending_replies.is_empty() {
        return;
    }
    let slice = pending_replies.make_contiguous();
    match try_write_to_fd(
        ctx.master.as_raw_fd(),
        &ctx.write_lock,
        &ctx.shutdown,
        &ctx.exited,
        slice,
    ) {
        Ok(written) => {
            pending_replies.drain(..written.min(pending_replies.len()));
        }
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
        Err(_) => pending_replies.clear(),
    }
}

#[cfg(unix)]
pub(super) fn process_pty_chunk(
    ctx: &PtyReaderContext,
    data: &[u8],
    scanner: &mut TerminalScanner,
    sync: &mut SyncOutputState,
    pending_replies: &mut VecDeque<u8>,
) {
    let mut responses: Vec<Vec<u8>> = Vec::new();
    let now = Instant::now();
    let saw_sync_end = {
        let mut guard = ctx.state.lock().unwrap_or_else(PoisonError::into_inner);
        process_pty_bytes_with_sync(data, scanner, &mut guard, &mut responses, sync, now)
    };

    for reply in responses {
        enqueue_reply_bytes(pending_replies, &reply);
    }
    drain_pending_replies(ctx, pending_replies);
    if sync.finish_batch(saw_sync_end, now) {
        (ctx.on_update)();
    }
}

#[cfg(unix)]
pub(super) fn reap_child_on_eof(ctx: &PtyReaderContext) {
    let mut exit_code = None;
    let mut confirmed_unreaped = false;
    for _ in 0..50 {
        if ctx.shutdown.load(Ordering::Acquire) {
            return;
        }
        let mut guard = ctx.child.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.reaped {
            exit_code = guard.exit_code;
            break;
        }
        if let Some(code) = guard.exited_status_nowait() {
            if guard.reaped {
                exit_code = code;
                break;
            }
            if guard.pid > 1 {
                if super::process_group_has_other_live_member(guard.pid) {
                    super::signal_process_group_only(guard.pid, libc::SIGHUP);
                    confirmed_unreaped = true;
                } else {
                    exit_code = guard.try_wait().or(code);
                }
            } else {
                exit_code = guard.try_wait().or(code);
            }
            break;
        }
        drop(guard);
        thread::sleep(Duration::from_millis(2));
    }

    if confirmed_unreaped {
        for _ in 0..10 {
            if ctx.shutdown.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        let mut guard = ctx.child.lock().unwrap_or_else(PoisonError::into_inner);
        if ctx.shutdown.load(Ordering::Acquire) {
            return;
        }
        if guard.reaped {
            exit_code = guard.exit_code;
        } else {
            if guard.pid > 1 && super::process_group_has_other_live_member(guard.pid) {
                super::signal_process_group_only(guard.pid, libc::SIGKILL);
            }
            exit_code = guard.try_wait();
        }
    }

    if !ctx.shutdown.load(Ordering::Acquire) {
        mark_exited(&ctx.state, true, exit_code, &ctx.on_update);
    }
}

#[cfg(unix)]
fn mark_exited(
    state: &Mutex<PtyState>,
    exited: bool,
    exit_code: Option<i32>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let changed = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        let prev_exited = guard.exited;
        let prev_code = guard.exit_code;
        guard.exited = exited;
        if exit_code.is_some() {
            guard.exit_code = exit_code;
        }
        guard.exited != prev_exited || guard.exit_code != prev_code
    };
    if changed {
        on_update();
    }
}
