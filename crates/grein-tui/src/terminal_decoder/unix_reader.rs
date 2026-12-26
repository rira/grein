#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KittyProbeResult {
    pub supported: bool,
    pub flags: Option<u8>,
    pub buffered_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadNextOutcome {
    Event(crate::terminal_decoder::parser::DecodedInput),
    Timeout,
    Eof,
}

#[cfg(unix)]
mod imp {
    use std::collections::VecDeque;
    use std::io::{self, Write};
    use std::os::unix::io::RawFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Once;
    use std::time::{Duration, Instant};

    use crossterm::event::Event;

    use super::{KittyProbeResult, ReadNextOutcome};
    use crate::terminal_decoder::parser::{
        DecodedInput, KittyProbeScanner, TerminalInputDecoder,
    };

    const ESC_IDLE_TIMEOUT: Duration = Duration::from_millis(25);
    const KITTY_AND_DA1_PROBE: &[u8] = b"\x1b[?u\x1b[c";

    static SIGWINCH_PENDING: AtomicBool = AtomicBool::new(false);
    static SIGWINCH_INIT: Once = Once::new();

    extern "C" fn handle_sigwinch(_sig: libc::c_int) {
        SIGWINCH_PENDING.store(true, Ordering::Release);
    }

    fn install_sigwinch_handler() {
        // SAFETY: `std::mem::zeroed()` is a valid initial representation for `libc::sigaction`
        // before setting fields; `handle_sigwinch` is an `extern "C"` handler performing only a
        // lock-free `AtomicBool::store` (async-signal-safe); `sa_mask` is initialized via
        // `sigemptyset`; and `libc::sigaction` receives a valid pointer with null `oldact`.
        SIGWINCH_INIT.call_once(|| unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle_sigwinch as *const () as usize;
            action.sa_flags = 0; // Omit SA_RESTART so blocking libc::poll wakes promptly on SIGWINCH.
            libc::sigemptyset(&mut action.sa_mask);
            let _ = libc::sigaction(libc::SIGWINCH, &action, std::ptr::null_mut());
        });
    }

    pub struct UnixRawInputReader {
        fd: RawFd,
        decoder: TerminalInputDecoder,
        pending: VecDeque<DecodedInput>,
        esc_pending_since: Option<Instant>,
        eof: bool,
    }

    impl UnixRawInputReader {
        pub fn new() -> io::Result<Self> {
            install_sigwinch_handler();
            Ok(Self::with_fd(libc::STDIN_FILENO))
        }

        pub fn with_fd(fd: RawFd) -> Self {
            install_sigwinch_handler();
            Self {
                fd,
                decoder: TerminalInputDecoder::new(),
                pending: VecDeque::new(),
                esc_pending_since: None,
                eof: false,
            }
        }

        pub fn push_initial_bytes(&mut self, bytes: &[u8]) {
            if bytes.is_empty() {
                return;
            }
            for ev in self.decoder.feed(bytes) {
                self.pending.push_back(ev);
            }
            self.sync_esc_timer();
        }

        pub fn read_next(&mut self, timeout: Duration) -> io::Result<Option<DecodedInput>> {
            match self.read_next_outcome(timeout)? {
                ReadNextOutcome::Event(ev) => Ok(Some(ev)),
                ReadNextOutcome::Timeout => Ok(None),
                ReadNextOutcome::Eof => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "terminal input closed (EOF)",
                )),
            }
        }

        pub fn read_next_outcome(&mut self, timeout: Duration) -> io::Result<ReadNextOutcome> {
            self.enqueue_resize_if_pending();
            if let Some(ev) = self.pending.pop_front() {
                return Ok(ReadNextOutcome::Event(ev));
            }
            if self.eof {
                return Ok(ReadNextOutcome::Eof);
            }

            let deadline = Instant::now() + timeout;
            let mut buf = [0u8; 4096];

            loop {
                if let Some(ev) = self.maybe_flush_idle_esc() {
                    return Ok(ReadNextOutcome::Event(ev));
                }

                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                let wait_dur = match self.esc_pending_since {
                    Some(since) => {
                        let until_esc_flush = ESC_IDLE_TIMEOUT.saturating_sub(now - since);
                        remaining.min(until_esc_flush)
                    }
                    None => remaining,
                };
                let timeout_ms = wait_dur.as_millis().min(i32::MAX as u128) as i32;

                if self.fd < 0 {
                    return Err(io::Error::from_raw_os_error(libc::EBADF));
                }
                let mut pfd = libc::pollfd {
                    fd: self.fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `self.fd >= 0` was validated above and `&mut pfd` points to a single
                // initialized `libc::pollfd` matching `nfds = 1`.
                let poll_ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if poll_ret < 0 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EINTR) {
                        self.enqueue_resize_if_pending();
                        if let Some(ev) = self.pending.pop_front() {
                            return Ok(ReadNextOutcome::Event(ev));
                        }
                        if Instant::now() >= deadline {
                            return Ok(self
                                .maybe_flush_idle_esc()
                                .map_or(ReadNextOutcome::Timeout, ReadNextOutcome::Event));
                        }
                        continue;
                    }
                    return Err(err);
                }

                if poll_ret == 0 {
                    if let Some(ev) = self.maybe_flush_idle_esc() {
                        return Ok(ReadNextOutcome::Event(ev));
                    }
                    if Instant::now() >= deadline {
                        return Ok(ReadNextOutcome::Timeout);
                    }
                    continue;
                }

                if (pfd.revents & libc::POLLIN) != 0 {
                    // SAFETY: `self.fd >= 0` was validated before polling and `buf` is a live
                    // writable stack buffer of length `buf.len()`; returned `n > 0` is sliced
                    // strictly within `..n as usize`.
                    let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n < 0 {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error() == Some(libc::EINTR) {
                            self.enqueue_resize_if_pending();
                            if let Some(ev) = self.pending.pop_front() {
                                return Ok(ReadNextOutcome::Event(ev));
                            }
                            continue;
                        }
                        return Err(err);
                    }
                    if n == 0 {
                        self.eof = true;
                        self.esc_pending_since = None;
                        return Ok(self
                            .decoder
                            .flush_idle()
                            .map_or(ReadNextOutcome::Eof, ReadNextOutcome::Event));
                    }
                    for ev in self.decoder.feed(&buf[..n as usize]) {
                        self.pending.push_back(ev);
                    }
                    self.reset_idle_timer();
                    if let Some(ev) = self.pending.pop_front() {
                        return Ok(ReadNextOutcome::Event(ev));
                    }
                } else if (pfd.revents & libc::POLLNVAL) != 0 {
                    return Err(io::Error::from_raw_os_error(libc::EBADF));
                } else if (pfd.revents & libc::POLLERR) != 0 && (pfd.revents & libc::POLLHUP) == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "terminal input poll error",
                    ));
                } else if (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0 {
                    self.eof = true;
                    self.esc_pending_since = None;
                    return Ok(self
                        .decoder
                        .flush_idle()
                        .map_or(ReadNextOutcome::Eof, ReadNextOutcome::Event));
                }

                if Instant::now() >= deadline {
                    return Ok(self
                        .maybe_flush_idle_esc()
                        .map_or(ReadNextOutcome::Timeout, ReadNextOutcome::Event));
                }
            }
        }

        pub fn probe_kitty_keyboard(timeout_ms: u64) -> io::Result<KittyProbeResult> {
            let mut stdout = io::stdout().lock();
            Self::probe_kitty_keyboard_io(libc::STDIN_FILENO, &mut stdout, timeout_ms)
        }

        pub fn probe_kitty_keyboard_io<W: Write>(
            fd: RawFd,
            writer: &mut W,
            timeout_ms: u64,
        ) -> io::Result<KittyProbeResult> {
            if fd < 0 {
                return Err(io::Error::from_raw_os_error(libc::EBADF));
            }
            writer.write_all(KITTY_AND_DA1_PROBE)?;
            writer.flush()?;

            let mut scanner = KittyProbeScanner::new();
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut buf = [0u8; 1024];

            while !scanner.da1_seen {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining_ms = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .min(i32::MAX as u128) as i32;
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `fd >= 0` was validated above and `&mut pfd` points to a single
                // initialized `libc::pollfd` matching `nfds = 1`.
                let poll_ret = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
                if poll_ret < 0 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return Err(err);
                }
                if poll_ret == 0 {
                    break;
                }
                if (pfd.revents & libc::POLLIN) != 0 {
                    // SAFETY: `fd >= 0` was validated above and `buf` is a live writable stack
                    // buffer of length `buf.len()`; returned `n > 0` is sliced strictly within
                    // `..n as usize`.
                    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n < 0 {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return Err(err);
                    }
                    if n == 0 {
                        break;
                    }
                    scanner.feed(&buf[..n as usize]);
                } else if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                    break;
                }
            }

            let buffered_bytes = scanner.finish();
            Ok(KittyProbeResult {
                supported: scanner.kitty_flags.is_some(),
                flags: scanner.kitty_flags,
                buffered_bytes,
            })
        }

        fn enqueue_resize_if_pending(&mut self) {
            if SIGWINCH_PENDING.swap(false, Ordering::AcqRel) {
                if let Ok((cols, rows)) = crossterm::terminal::size() {
                    self.pending.push_back(DecodedInput {
                        event: Event::Resize(cols, rows),
                        raw_bytes: Vec::new(),
                    });
                }
            }
        }

        fn sync_esc_timer(&mut self) {
            if self.decoder.has_pending_idle_flush() {
                if self.esc_pending_since.is_none() {
                    self.esc_pending_since = Some(Instant::now());
                }
            } else {
                self.esc_pending_since = None;
            }
        }

        fn reset_idle_timer(&mut self) {
            self.esc_pending_since = self.decoder.has_pending_idle_flush().then(Instant::now);
        }

        fn maybe_flush_idle_esc(&mut self) -> Option<DecodedInput> {
            let since = self.esc_pending_since?;
            if since.elapsed() >= ESC_IDLE_TIMEOUT {
                self.esc_pending_since = None;
                return self.decoder.flush_idle();
            }
            None
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use std::io;
    use std::time::Duration;

    use super::{KittyProbeResult, ReadNextOutcome};
    use crate::terminal_decoder::parser::DecodedInput;

    #[derive(Debug, Default)]
    pub struct UnixRawInputReader;

    impl UnixRawInputReader {
        pub fn new() -> io::Result<Self> {
            Ok(Self)
        }

        pub fn push_initial_bytes(&mut self, _bytes: &[u8]) {}

        pub fn read_next(&mut self, timeout: Duration) -> io::Result<Option<DecodedInput>> {
            match self.read_next_outcome(timeout)? {
                ReadNextOutcome::Event(ev) => Ok(Some(ev)),
                ReadNextOutcome::Timeout => Ok(None),
                ReadNextOutcome::Eof => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "terminal input closed (EOF)",
                )),
            }
        }

        pub fn read_next_outcome(&mut self, timeout: Duration) -> io::Result<ReadNextOutcome> {
            if crossterm::event::poll(timeout)? {
                let event = crossterm::event::read()?;
                Ok(ReadNextOutcome::Event(DecodedInput {
                    event,
                    raw_bytes: Vec::new(),
                }))
            } else {
                Ok(ReadNextOutcome::Timeout)
            }
        }

        pub fn probe_kitty_keyboard(_timeout_ms: u64) -> io::Result<KittyProbeResult> {
            let supported = crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);
            Ok(KittyProbeResult {
                supported,
                flags: supported.then_some(0),
                buffered_bytes: Vec::new(),
            })
        }
    }
}

pub use imp::UnixRawInputReader;
