use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};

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

#[derive(Clone)]
struct PanicRestoreState {
    host_id: u64,
    plan: TerminalProtocolPlan,
    active_modes: ActiveTerminalModes,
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
                let _ = restore_with_writer(
                    &mut stdout,
                    &st.plan,
                    &mut st.active_modes,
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
    let mut first_err: Option<io::Error> = None;
    if !plan.leave_bytes.is_empty() {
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

const MODIFY_OTHER_KEYS_ENTER: &[u8] = b"\x1b[>4;2m";
const MODIFY_OTHER_KEYS_LEAVE: &[u8] = b"\x1b[>4m";

pub(crate) fn apply_kitty_probe_fallback(
    adapter_kind: crate::terminal::port::TerminalKind,
    plan: &mut TerminalProtocolPlan,
) {
    use crate::terminal::port::TerminalKind;
    match adapter_kind {
        TerminalKind::GenericXterm | TerminalKind::WezTerm | TerminalKind::Zellij => {
            plan.enter_bytes = MODIFY_OTHER_KEYS_ENTER.to_vec();
            plan.leave_bytes = MODIFY_OTHER_KEYS_LEAVE.to_vec();
            plan.expects_kitty_pop = false;
        }
        _ => {
            plan.enter_bytes.clear();
            plan.leave_bytes.clear();
            plan.expects_kitty_pop = false;
        }
    }
}

pub struct TerminalSessionHost {
    adapter: Arc<dyn TerminalAdapter>,
    env: TerminalEnv,
    capabilities: TerminalCapabilities,
    plan: TerminalProtocolPlan,
    active_modes: ActiveTerminalModes,
    pending_input_bytes: Vec<u8>,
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
            });
        }
        let mut pending_input_bytes = Vec::new();
        if let Some(timeout_ms) = plan.probe_kitty_timeout_ms {
            if let Ok(probe) =
                crate::terminal::decoder::UnixRawInputReader::probe_kitty_keyboard(timeout_ms)
            {
                pending_input_bytes = probe.buffered_bytes;
                if !probe.supported {
                    apply_kitty_probe_fallback(adapter.kind(), &mut plan);
                }
            } else {
                apply_kitty_probe_fallback(adapter.kind(), &mut plan);
            }
        }
        let mut active_modes = ActiveTerminalModes {
            raw_mode: true,
            alternate_screen: opts.alternate_screen,
            mouse_capture: opts.mouse_capture,
            bracketed_paste: opts.bracketed_paste,
            focus_change: opts.focus_change && capabilities.focus_events,
            keyboard_enhanced: plan.expects_kitty_pop,
        };

        if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
            *guard = Some(PanicRestoreState {
                host_id,
                plan: plan.clone(),
                active_modes,
            });
        }

        let mut stdout = io::stdout().lock();
        if let Err(err) = write_enter_sequence(&mut stdout, &opts, &capabilities, &plan) {
            if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
                if guard.as_ref().is_some_and(|st| st.host_id == host_id) {
                    *guard = None;
                }
            }
            let _ = restore_with_writer(&mut stdout, &plan, &mut active_modes, disable_raw_mode);
            return Err(err);
        }

        Ok(Self {
            adapter,
            env,
            capabilities,
            plan,
            active_modes,
            pending_input_bytes,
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
            keyboard_enhanced: plan.expects_kitty_pop,
        };

        if let Err(err) = write_enter_sequence(writer, &opts, &capabilities, &plan) {
            let _ = restore_with_writer(writer, &plan, &mut active_modes, disable_raw);
            return Err(err);
        }

        Ok(Self {
            adapter,
            env,
            capabilities,
            plan,
            active_modes,
            pending_input_bytes: Vec::new(),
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
        self.active = false;
        if self.owns_real_tty {
            if let Ok(mut guard) = PANIC_RESTORE_STATE.lock() {
                if guard.as_ref().is_some_and(|st| st.host_id == self.host_id) {
                    *guard = None;
                }
            }
        }
        restore_with_writer(writer, &self.plan, &mut self.active_modes, disable_raw)
    }

    pub fn is_active(&self) -> bool {
        self.active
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
            let _ = restore_with_writer(
                &mut stdout,
                &self.plan,
                &mut self.active_modes,
                disable_raw_mode,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::port::TerminalKind;

    #[test]
    fn kitty_probe_fallback_uses_modify_other_keys_for_generic_wezterm_and_zellij() {
        for kind in [
            TerminalKind::GenericXterm,
            TerminalKind::WezTerm,
            TerminalKind::Zellij,
        ] {
            let mut plan = TerminalProtocolPlan {
                enter_bytes: b"\x1b[>1u".to_vec(),
                probe_kitty_timeout_ms: Some(120),
                expects_kitty_pop: true,
                leave_bytes: b"\x1b[<u".to_vec(),
            };
            apply_kitty_probe_fallback(kind, &mut plan);
            assert_eq!(plan.enter_bytes, b"\x1b[>4;2m", "{kind:?}");
            assert_eq!(plan.leave_bytes, b"\x1b[>4m", "{kind:?}");
            assert!(!plan.expects_kitty_pop, "{kind:?}");
        }

        let mut other = TerminalProtocolPlan {
            enter_bytes: b"\x1b[>1u".to_vec(),
            probe_kitty_timeout_ms: Some(120),
            expects_kitty_pop: true,
            leave_bytes: b"\x1b[<u".to_vec(),
        };
        apply_kitty_probe_fallback(TerminalKind::AppleTerminal, &mut other);
        assert!(other.enter_bytes.is_empty());
        assert!(other.leave_bytes.is_empty());
        assert!(!other.expects_kitty_pop);
    }
}
