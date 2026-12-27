#[cfg(unix)]
use std::fs::File;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

#[cfg(unix)]
use super::shell_vt;

pub(super) const TRUNCATED_SUFFIX: &str = "\n...[truncated]";

struct OutputCapture {
    limit: usize,
    bytes: Vec<u8>,
    exceeded: bool,
    normalize_crlf: bool,
    pending_cr: bool,
}

impl OutputCapture {
    fn new(limit: usize, normalize_crlf: bool) -> Self {
        Self {
            limit,
            bytes: Vec::new(),
            exceeded: false,
            normalize_crlf,
            pending_cr: false,
        }
    }

    fn push_raw_byte(&mut self, byte: u8) {
        let cap = self.limit.saturating_add(1);
        if self.bytes.len() < cap {
            self.bytes.push(byte);
        } else {
            self.exceeded = true;
        }
    }

    fn push_raw_slice(&mut self, chunk: &[u8]) {
        let cap = self.limit.saturating_add(1);
        if self.bytes.len() < cap {
            let remaining = cap - self.bytes.len();
            let take = remaining.min(chunk.len());
            self.bytes.extend_from_slice(&chunk[..take]);
            if chunk.len() > take {
                self.exceeded = true;
            }
        } else if !chunk.is_empty() {
            self.exceeded = true;
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if !self.normalize_crlf {
            self.push_raw_slice(chunk);
            return;
        }
        for &b in chunk {
            if self.pending_cr {
                if b == b'\n' {
                    self.pending_cr = false;
                    self.push_raw_byte(b'\n');
                } else if b == b'\r' {
                    self.push_raw_byte(b'\r');
                } else {
                    self.pending_cr = false;
                    self.push_raw_byte(b'\r');
                    self.push_raw_byte(b);
                }
            } else if b == b'\r' {
                self.pending_cr = true;
            } else {
                self.push_raw_byte(b);
            }
        }
    }

    fn finalize(&mut self) {
        if self.pending_cr {
            self.pending_cr = false;
            self.push_raw_byte(b'\r');
        }
    }

    fn format_output(&mut self) -> String {
        self.finalize();
        let text = String::from_utf8_lossy(&self.bytes);
        if text.len() <= self.limit && !self.exceeded {
            return text.into_owned();
        }
        let mut end = self.limit.min(text.len());
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::with_capacity(end + TRUNCATED_SUFFIX.len());
        out.push_str(&text[..end]);
        out.push_str(TRUNCATED_SUFFIX);
        out
    }
}

enum CaptureSink {
    Raw(OutputCapture),
    #[cfg(unix)]
    PtyVt(Box<shell_vt::ShellVtCapture>),
}

impl CaptureSink {
    fn push(&mut self, chunk: &[u8]) {
        match self {
            Self::Raw(capture) => capture.push(chunk),
            #[cfg(unix)]
            Self::PtyVt(capture) => capture.push(chunk),
        }
    }

    fn format_output(&mut self) -> String {
        match self {
            Self::Raw(capture) => capture.format_output(),
            #[cfg(unix)]
            Self::PtyVt(capture) => capture.format_output(TRUNCATED_SUFFIX),
        }
    }
}

pub(super) struct PipeReader {
    capture: Arc<Mutex<CaptureSink>>,
    done_rx: mpsc::Receiver<()>,
    handle: Option<JoinHandle<()>>,
    #[cfg(unix)]
    wake_write: Option<OwnedFd>,
    #[cfg(unix)]
    shutdown: Arc<AtomicBool>,
}

impl PipeReader {
    pub(super) fn spawn<R: Read + Send + 'static>(
        pipe: Option<R>,
        limit: usize,
        normalize_crlf: bool,
    ) -> Self {
        let capture = Arc::new(Mutex::new(CaptureSink::Raw(OutputCapture::new(
            limit,
            normalize_crlf,
        ))));
        let (done_tx, done_rx) = mpsc::channel();
        let handle = match pipe {
            Some(mut reader) => {
                let capture_ref = Arc::clone(&capture);
                Some(thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if let Ok(mut guard) = capture_ref.lock() {
                                    guard.push(&buf[..n]);
                                }
                            }
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = done_tx.send(());
                }))
            }
            None => {
                let _ = done_tx.send(());
                None
            }
        };
        Self {
            capture,
            done_rx,
            handle,
            #[cfg(unix)]
            wake_write: None,
            #[cfg(unix)]
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(unix)]
    pub(super) fn spawn_pty(
        master_fd: OwnedFd,
        mut keepalive: Option<File>,
        wake_read: OwnedFd,
        wake_write: OwnedFd,
        limit: usize,
    ) -> Self {
        let capture = Arc::new(Mutex::new(CaptureSink::PtyVt(Box::new(
            shell_vt::ShellVtCapture::new(limit),
        ))));
        let (done_tx, done_rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let capture_ref = Arc::clone(&capture);
        let shutdown_ref = Arc::clone(&shutdown);
        let handle = Some(thread::spawn(move || {
            let mut wake_read = Some(wake_read);
            let mut buf = [0u8; 4096];
            loop {
                let wake_poll_fd = wake_read.as_ref().map_or(-1, AsRawFd::as_raw_fd);
                let wake_events = if wake_read.is_some() { libc::POLLIN } else { 0 };
                let mut fds = [
                    libc::pollfd {
                        fd: master_fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_poll_fd,
                        events: wake_events,
                        revents: 0,
                    },
                ];
                // SAFETY: `fds` holds 2 initialized `libc::pollfd` entries matching `fds.len()`,
                // `master_fd` is a live `OwnedFd`, and `fds[1].fd` is either a live `wake_read`
                // `OwnedFd` or `-1` (ignored by `poll`).
                let prc = unsafe {
                    libc::poll(
                        fds.as_mut_ptr(),
                        fds.len() as libc::nfds_t,
                        crate::pty_session::unix::POLL_TIMEOUT_MS,
                    )
                };
                if prc < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }

                let mut hit_eof = false;
                loop {
                    // SAFETY: `master_fd` is a live `OwnedFd` and `buf` is a writable stack buffer
                    // of length `buf.len()`; returned `n > 0` is sliced strictly within `..n as usize`.
                    let n = unsafe {
                        libc::read(master_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                    };
                    if n > 0 {
                        if let Ok(mut guard) = capture_ref.lock() {
                            guard.push(&buf[..n as usize]);
                        }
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

                if hit_eof {
                    break;
                }

                if (fds[1].revents
                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
                    != 0
                {
                    wake_read = None;
                    if keepalive.take().is_some() {
                        continue;
                    }
                }

                if keepalive.is_none()
                    && ((fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                        || shutdown_ref.load(Ordering::Acquire))
                {
                    break;
                }
            }
            let _ = done_tx.send(());
        }));
        Self {
            capture,
            done_rx,
            handle,
            wake_write: Some(wake_write),
            shutdown,
        }
    }

    pub(super) fn signal_child_exited(&mut self) {
        #[cfg(unix)]
        if let Some(wake_write) = self.wake_write.take() {
            let byte = [1u8; 1];
            let ptr = byte.as_ptr().cast();
            let len = byte.len();
            // SAFETY: `wake_write` is a live owned pipe write-end FD and `byte` is a valid 1-byte
            // readable buffer.
            let _ = unsafe { libc::write(wake_write.as_raw_fd(), ptr, len) };
            drop(wake_write);
        }
    }

    pub(super) fn finish_until(mut self, drain_deadline: Option<Instant>) -> String {
        let finished = match drain_deadline {
            None => true,
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                self.done_rx.recv_timeout(wait).is_ok()
            }
        };
        if finished {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        } else {
            #[cfg(unix)]
            {
                self.shutdown.store(true, Ordering::Release);
                self.signal_child_exited();
            }
        }
        self.capture
            .lock()
            .map(|mut guard| guard.format_output())
            .unwrap_or_default()
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.shutdown.store(true, Ordering::Release);
            self.signal_child_exited();
        }
    }
}
