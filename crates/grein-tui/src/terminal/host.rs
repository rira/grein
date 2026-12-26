use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture,
};
use crossterm::queue;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};

use crate::terminal::env::TerminalEnv;
use crate::terminal::port::{
    ActiveTerminalModes, TerminalAdapter, TerminalCapabilities, TerminalProtocolPlan,
    TerminalSessionOptions,
};

const SYNC_OUTPUT_END_SEQ: &[u8] = b"\x1b[?2026l";
const OSC8_CLOSE_SEQ: &[u8] = b"\x1b]8;;\x1b\\";

#[derive(Clone)]
struct PanicRestoreState {
    host_id: u64,
    plan: TerminalProtocolPlan,
    active_modes: ActiveTerminalModes,
    protocol_entered: bool,
}

static PANIC_HOOK_ONCE: Once = Once::new();
static NEXT_HOST_ID: AtomicU64 = AtomicU64::new(1);
static PANIC_RESTORE_STATE: Mutex<Option<PanicRestoreState>> = Mutex::new(None);

fn install_panic_restore_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let state = PANIC_RESTORE_STATE
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(mut st) = state {
                let mut stdout = io::stdout().lock();
                let _ = restore_with_writer_gated(
                    &mut stdout,
                    &st.plan,
                    &mut st.active_modes,
                    st.protocol_entered,
                    disable_raw_mode,
                );
            }
            prev(info);
        }));
    });
}

fn write_enter_sequence<W: Write>(
    writer: &mut W,
    opts: &TerminalSessionOptions,
    capabilities: &TerminalCapabilities,
    plan: &TerminalProtocolPlan,
) -> io::Result<()> {
    if opts.alternate_screen {
        queue!(writer, EnterAlternateScreen)?;
    }
    if opts.bracketed_paste {
        queue!(writer, EnableBracketedPaste)?;
    }
    if opts.mouse_capture {
        queue!(writer, EnableMouseCapture)?;
    }
    if opts.focus_change && capabilities.focus_events {
        queue!(writer, EnableFocusChange)?;
    }
    if !plan.enter_bytes.is_empty() {
        writer.write_all(&plan.enter_bytes)?;
    }
    writer.flush()
}

fn record_io_err(first_err: &mut Option<io::Error>, res: io::Result<()>) {
    if let Err(err) = res {
        if first_err.is_none() {
            *first_err = Some(err);
        }
    }
}

pub fn restore_with_writer<W: Write>(
    writer: &mut W,
    plan: &TerminalProtocolPlan,
    modes: &mut ActiveTerminalModes,
    disable_raw: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    restore_with_writer_gated(writer, plan, modes, true, disable_raw)
}

pub(crate) fn restore_with_writer_gated<W: Write>(
    writer: &mut W,
    plan: &TerminalProtocolPlan,
    modes: &mut ActiveTerminalModes,
    protocol_entered: bool,
    disable_raw: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut first_err: Option<io::Error> = None;
    record_io_err(&mut first_err, writer.write_all(SYNC_OUTPUT_END_SEQ));
    record_io_err(&mut first_err, writer.write_all(OSC8_CLOSE_SEQ));
    if protocol_entered && !plan.leave_bytes.is_empty() {
        record_io_err(&mut first_err, writer.write_all(&plan.leave_bytes));
    }
    if modes.focus_change {
        record_io_err(&mut first_err, queue!(writer, DisableFocusChange));
    }
    if modes.mouse_capture {
        record_io_err(&mut first_err, queue!(writer, DisableMouseCapture));
    }
    if modes.bracketed_paste {
        record_io_err(&mut first_err, queue!(writer, DisableBracketedPaste));
    }
    record_io_err(&mut first_err, queue!(writer, Show));
    if modes.alternate_screen {
        record_io_err(&mut first_err, queue!(writer, LeaveAlternateScreen));
    }
    record_io_err(&mut first_err, writer.flush());

    if modes.raw_mode {
        record_io_err(&mut first_err, disable_raw());
    }
    *modes = ActiveTerminalModes::default();

    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(crate) fn apply_kitty_probe_fallback(plan: &mut TerminalProtocolPlan) {
    plan.enter_bytes = std::mem::take(&mut plan.fallback_enter_bytes);
    plan.leave_bytes = std::mem::take(&mut plan.fallback_leave_bytes);
    plan.expects_kitty_pop = false;
}

pub struct TerminalSessionHost {
    adapter: Arc<dyn TerminalAdapter>,
    env: TerminalEnv,
    capabilities: TerminalCapabilities,
    plan: TerminalProtocolPlan,
    active_modes: ActiveTerminalModes,
    pending_input_bytes: Vec<u8>,
    protocol_entered: bool,
    active: bool,
    owns_real_tty: bool,
    host_id: u64,
}

impl TerminalSessionHost {
    pub fn new(
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        opts: TerminalSessionOptions,
    ) -> io::Result<Self> {
        if !(io::stdout().is_terminal() && io::stdin().is_terminal()) {
            return Ok(Self::inactive(adapter, env, opts));
        }

        let capabilities = adapter.capabilities(&env);
        let mut plan = adapter.protocol_plan(&env, &opts);
        let host_id = NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed);
        install_panic_restore_hook();

        enable_raw_mode()?;
        let initial_modes = ActiveTerminalModes {
            raw_mode: true,
            ..ActiveTerminalModes::default()
        };
        if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
            *guard = Some(PanicRestoreState {
                host_id,
                plan: plan.clone(),
                active_modes: initial_modes,
                protocol_entered: false,
            });
        }
        let mut pending_input_bytes = Vec::new();
        if let Some(timeout_ms) = plan.probe_kitty_timeout_ms {
            if let Ok(probe) =
                crate::terminal::decoder::UnixRawInputReader::probe_kitty_keyboard(timeout_ms)
            {
                pending_input_bytes = probe.buffered_bytes;
                if !probe.supported {
                    apply_kitty_probe_fallback(&mut plan);
                }
            } else {
                apply_kitty_probe_fallback(&mut plan);
            }
        }
        let mut active_modes = ActiveTerminalModes {
            raw_mode: true,
            alternate_screen: opts.alternate_screen,
            mouse_capture: opts.mouse_capture,
            bracketed_paste: opts.bracketed_paste,
            focus_change: opts.focus_change && capabilities.focus_events,
            keyboard_enhanced: false,
        };

        if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
            *guard = Some(PanicRestoreState {
                host_id,
                plan: plan.clone(),
                active_modes,
                protocol_entered: false,
            });
        }

        let mut stdout = io::stdout().lock();
        if let Err(err) = write_enter_sequence(&mut stdout, &opts, &capabilities, &plan) {
            if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
                if guard.as_ref().is_some_and(|st| st.host_id == host_id) {
                    *guard = None;
                }
            }
            let _ = restore_with_writer_gated(
                &mut stdout,
                &plan,
                &mut active_modes,
                false,
                disable_raw_mode,
            );
            return Err(err);
        }

        active_modes.keyboard_enhanced = plan.expects_kitty_pop;
        if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
            if let Some(st) = guard.as_mut().filter(|st| st.host_id == host_id) {
                st.active_modes = active_modes;
                st.protocol_entered = true;
            }
        }

        Ok(Self {
            adapter,
            env,
            capabilities,
            plan,
            active_modes,
            pending_input_bytes,
            protocol_entered: true,
            active: true,
            owns_real_tty: true,
            host_id,
        })
    }

    pub fn inactive(
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        opts: TerminalSessionOptions,
    ) -> Self {
        let capabilities = adapter.capabilities(&env);
        let plan = adapter.protocol_plan(&env, &opts);
        Self {
            adapter,
            env,
            capabilities,
            plan,
            active_modes: ActiveTerminalModes::default(),
            pending_input_bytes: Vec::new(),
            protocol_entered: false,
            active: false,
            owns_real_tty: false,
            host_id: NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn enter_with_writer<W: Write>(
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        opts: TerminalSessionOptions,
        writer: &mut W,
        enable_raw: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::enter_with_writer_with_rollback(adapter, env, opts, writer, enable_raw, || Ok(()))
    }

    pub fn enter_with_writer_with_rollback<W: Write>(
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        opts: TerminalSessionOptions,
        writer: &mut W,
        enable_raw: impl FnOnce() -> io::Result<()>,
        disable_raw: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        let capabilities = adapter.capabilities(&env);
        let plan = adapter.protocol_plan(&env, &opts);
        enable_raw()?;

        let mut active_modes = ActiveTerminalModes {
            raw_mode: true,
            alternate_screen: opts.alternate_screen,
            mouse_capture: opts.mouse_capture,
            bracketed_paste: opts.bracketed_paste,
            focus_change: opts.focus_change && capabilities.focus_events,
            keyboard_enhanced: false,
        };

        if let Err(err) = write_enter_sequence(writer, &opts, &capabilities, &plan) {
            let _ = restore_with_writer_gated(writer, &plan, &mut active_modes, false, disable_raw);
            return Err(err);
        }

        active_modes.keyboard_enhanced = plan.expects_kitty_pop;
        Ok(Self {
            adapter,
            env,
            capabilities,
            plan,
            active_modes,
            pending_input_bytes: Vec::new(),
            protocol_entered: true,
            active: true,
            owns_real_tty: false,
            host_id: NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed),
        })
    }

    pub fn leave_with_writer<W: Write>(
        &mut self,
        writer: &mut W,
        disable_raw: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        let protocol_entered = self.protocol_entered;
        self.protocol_entered = false;
        self.active = false;
        if self.owns_real_tty {
            if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
                if guard.as_ref().is_some_and(|st| st.host_id == self.host_id) {
                    *guard = None;
                }
            }
        }
        restore_with_writer_gated(
            writer,
            &self.plan,
            &mut self.active_modes,
            protocol_entered,
            disable_raw,
        )
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn protocol_entered(&self) -> bool {
        self.protocol_entered
    }

    pub fn active_modes(&self) -> ActiveTerminalModes {
        self.active_modes
    }

    pub fn adapter(&self) -> &Arc<dyn TerminalAdapter> {
        &self.adapter
    }

    pub fn env(&self) -> &TerminalEnv {
        &self.env
    }

    pub fn capabilities(&self) -> &TerminalCapabilities {
        &self.capabilities
    }

    pub fn plan(&self) -> &TerminalProtocolPlan {
        &self.plan
    }

    pub fn take_pending_input_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_input_bytes)
    }

    pub fn set_mouse_capture(&mut self, enabled: bool) -> io::Result<()> {
        if !self.active || self.active_modes.mouse_capture == enabled {
            return Ok(());
        }
        if !self.owns_real_tty {
            self.active_modes.mouse_capture = enabled;
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        self.set_mouse_capture_with_writer(enabled, &mut stdout)
    }

    pub fn set_mouse_capture_with_writer<W: Write>(
        &mut self,
        enabled: bool,
        writer: &mut W,
    ) -> io::Result<()> {
        if !self.active || self.active_modes.mouse_capture == enabled {
            return Ok(());
        }
        if enabled {
            queue!(writer, EnableMouseCapture)?;
        } else {
            queue!(writer, DisableMouseCapture)?;
        }
        writer.flush()?;
        self.active_modes.mouse_capture = enabled;
        if self.owns_real_tty {
            if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
                if let Some(st) = guard.as_mut().filter(|st| st.host_id == self.host_id) {
                    st.active_modes.mouse_capture = enabled;
                }
            }
        }
        Ok(())
    }
}

impl Drop for TerminalSessionHost {
    fn drop(&mut self) {
        if !(self.active && self.owns_real_tty) {
            return;
        }
        let protocol_entered = self.protocol_entered;
        self.protocol_entered = false;
        self.active = false;
        let still_registered = PANIC_RESTORE_STATE
            .lock()
            .ok()
            .is_some_and(|mut guard| {
                if guard.as_ref().is_some_and(|st| st.host_id == self.host_id) {
                    *guard = None;
                    true
                } else {
                    false
                }
            });
        if still_registered || !std::thread::panicking() {
            let mut stdout = io::stdout().lock();
            let _ = restore_with_writer_gated(
                &mut stdout,
                &self.plan,
                &mut self.active_modes,
                protocol_entered,
                disable_raw_mode,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_probe_fallback_swaps_provider_declared_fallback_bytes() {
        let mut with_fallback = TerminalProtocolPlan {
            enter_bytes: b"\x1b[>1u".to_vec(),
            probe_kitty_timeout_ms: Some(120),
            expects_kitty_pop: true,
            leave_bytes: b"\x1b[<u".to_vec(),
            fallback_enter_bytes: b"\x1b[>4;2m".to_vec(),
            fallback_leave_bytes: b"\x1b[>4m".to_vec(),
        };
        apply_kitty_probe_fallback(&mut with_fallback);
        assert_eq!(with_fallback.enter_bytes, b"\x1b[>4;2m");
        assert_eq!(with_fallback.leave_bytes, b"\x1b[>4m");
        assert!(!with_fallback.expects_kitty_pop);

        let mut without_fallback = TerminalProtocolPlan {
            enter_bytes: b"\x1b[>1u".to_vec(),
            probe_kitty_timeout_ms: Some(120),
            expects_kitty_pop: true,
            leave_bytes: b"\x1b[<u".to_vec(),
            ..TerminalProtocolPlan::default()
        };
        apply_kitty_probe_fallback(&mut without_fallback);
        assert!(without_fallback.enter_bytes.is_empty());
        assert!(without_fallback.leave_bytes.is_empty());
        assert!(!without_fallback.expects_kitty_pop);
    }

    struct StubKittyAdapter;

    impl TerminalAdapter for StubKittyAdapter {
        fn kind(&self) -> crate::terminal::port::TerminalKind {
            crate::terminal::port::TerminalKind::Kitty
        }

        fn display_name(&self) -> &'static str {
            "Stub Kitty"
        }

        fn matches(&self, _env: &TerminalEnv) -> Option<u8> {
            Some(1)
        }

        fn capabilities(&self, _env: &TerminalEnv) -> TerminalCapabilities {
            TerminalCapabilities {
                color: crate::terminal::port::ColorCapability::TrueColor,
                keyboard_protocol:
                    crate::terminal::port::KeyboardProtocolPolicy::KittyDisambiguate,
                osc52_clipboard: true,
                osc8_hyperlinks: true,
                focus_events: true,
                bracketed_paste: true,
                notes: Vec::new(),
            }
        }

        fn protocol_plan(
            &self,
            _env: &TerminalEnv,
            _opts: &TerminalSessionOptions,
        ) -> TerminalProtocolPlan {
            TerminalProtocolPlan {
                enter_bytes: b"\x1b[>1u".to_vec(),
                leave_bytes: b"\x1b[<u".to_vec(),
                expects_kitty_pop: true,
                ..TerminalProtocolPlan::default()
            }
        }

        fn encode_osc52(&self, _payload_b64: &str) -> String {
            String::new()
        }

        fn diagnostic_hints(&self, _env: &TerminalEnv) -> Vec<crate::terminal::port::TerminalHint> {
            Vec::new()
        }
    }

    struct FailOnEnterWriter {
        buf: Vec<u8>,
        fail_needle: &'static [u8],
        failed_once: bool,
    }

    impl Write for FailOnEnterWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if !self.failed_once
                && data
                    .windows(self.fail_needle.len())
                    .any(|w| w == self.fail_needle)
            {
                self.failed_once = true;
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "enter failed"));
            }
            self.buf.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn restore_with_writer_emits_cleanup_sequences_before_leave_alt_screen() {
        let plan = TerminalProtocolPlan {
            leave_bytes: b"\x1b[<u".to_vec(),
            expects_kitty_pop: true,
            ..TerminalProtocolPlan::default()
        };
        let mut modes = ActiveTerminalModes {
            raw_mode: true,
            alternate_screen: true,
            mouse_capture: true,
            bracketed_paste: true,
            focus_change: true,
            keyboard_enhanced: true,
        };
        let mut out = Vec::new();
        let mut disabled_raw = false;
        restore_with_writer(&mut out, &plan, &mut modes, || {
            disabled_raw = true;
            Ok(())
        })
        .expect("restore succeeds");

        let sync_end = find_subslice(&out, SYNC_OUTPUT_END_SEQ).expect("sync end seq");
        let osc8_close = find_subslice(&out, OSC8_CLOSE_SEQ).expect("osc8 close seq");
        let leave_proto = find_subslice(&out, b"\x1b[<u").expect("kitty leave seq");
        let cursor_show = find_subslice(&out, b"\x1b[?25h").expect("cursor show seq");
        let leave_alt = find_subslice(&out, b"\x1b[?1049l").expect("leave alt screen seq");

        assert!(sync_end < leave_alt);
        assert!(osc8_close < leave_alt);
        assert!(leave_proto < leave_alt);
        assert!(cursor_show < leave_alt);
        assert!(disabled_raw);
        assert_eq!(modes, ActiveTerminalModes::default());
    }

    #[test]
    fn restore_with_writer_gated_skips_leave_bytes_when_protocol_not_entered() {
        let plan = TerminalProtocolPlan {
            leave_bytes: b"\x1b[<u".to_vec(),
            expects_kitty_pop: true,
            ..TerminalProtocolPlan::default()
        };
        let mut modes = ActiveTerminalModes {
            raw_mode: true,
            alternate_screen: true,
            mouse_capture: true,
            bracketed_paste: true,
            focus_change: true,
            keyboard_enhanced: false,
        };
        let mut out = Vec::new();
        let mut disabled_raw = false;
        restore_with_writer_gated(&mut out, &plan, &mut modes, false, || {
            disabled_raw = true;
            Ok(())
        })
        .expect("restore succeeds");

        assert!(find_subslice(&out, SYNC_OUTPUT_END_SEQ).is_some());
        assert!(find_subslice(&out, OSC8_CLOSE_SEQ).is_some());
        assert!(find_subslice(&out, b"\x1b[?25h").is_some());
        assert!(find_subslice(&out, b"\x1b[?1049l").is_some());
        assert!(find_subslice(&out, b"\x1b[<u").is_none());
        assert!(disabled_raw);
        assert_eq!(modes, ActiveTerminalModes::default());
    }

    #[test]
    fn enter_failure_does_not_emit_leave_bytes_and_success_gates_leave() {
        let mut fail_writer = FailOnEnterWriter {
            buf: Vec::new(),
            fail_needle: b"\x1b[>1u",
            failed_once: false,
        };
        let mut rolled_back_raw = false;
        let err = TerminalSessionHost::enter_with_writer_with_rollback(
            Arc::new(StubKittyAdapter),
            TerminalEnv::default(),
            TerminalSessionOptions::default(),
            &mut fail_writer,
            || Ok(()),
            || {
                rolled_back_raw = true;
                Ok(())
            },
        )
        .err()
        .expect("enter must fail");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert!(rolled_back_raw);
        assert!(find_subslice(&fail_writer.buf, b"\x1b[<u").is_none());
        assert!(find_subslice(&fail_writer.buf, SYNC_OUTPUT_END_SEQ).is_some());
        assert!(find_subslice(&fail_writer.buf, OSC8_CLOSE_SEQ).is_some());
        assert!(find_subslice(&fail_writer.buf, b"\x1b[?25h").is_some());

        let mut ok_writer = Vec::new();
        let mut host = TerminalSessionHost::enter_with_writer_with_rollback(
            Arc::new(StubKittyAdapter),
            TerminalEnv::default(),
            TerminalSessionOptions::default(),
            &mut ok_writer,
            || Ok(()),
            || Ok(()),
        )
        .expect("enter succeeds");
        assert!(host.protocol_entered());
        assert!(host.active_modes().keyboard_enhanced);

        let mut leave_out = Vec::new();
        host.leave_with_writer(&mut leave_out, || Ok(()))
            .expect("leave succeeds");
        assert!(!host.protocol_entered());
        assert!(find_subslice(&leave_out, b"\x1b[<u").is_some());
        assert!(find_subslice(&leave_out, SYNC_OUTPUT_END_SEQ).is_some());
        assert!(find_subslice(&leave_out, OSC8_CLOSE_SEQ).is_some());
        assert!(find_subslice(&leave_out, b"\x1b[?25h").is_some());
        assert!(find_subslice(&leave_out, b"\x1b[?1049l").is_some());
    }
}
