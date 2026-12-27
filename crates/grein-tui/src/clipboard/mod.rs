use std::io::{self, IsTerminal, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::terminal::providers::default_adapter;
use crate::terminal::{TerminalAdapter, TerminalEnv};

mod clipboard_image;
mod image_backends;
pub(crate) use clipboard_image::is_image_validation_error;
pub use clipboard_image::{
    detect_image_mime_type, encode_image_attachment, is_wsl_env, is_wsl_from_env,
    is_wsl_from_env_and_kernel, native_image_readers, native_image_readers_for_env,
    normalize_image_mime_type, read_image_with_backends, ClipboardImageReaderBackend,
    CommandOutput, CommandRunner, MacOsOsascriptBackend, MacOsPngpasteBackend, SystemCommandRunner,
    WaylandImageReaderBackend, WslPowershellImageReaderBackend, X11ImageReaderBackend,
    MAX_CLIPBOARD_IMAGE_BYTES,
};

pub const MAX_OSC52_RAW_BYTES: usize = 74_994;

pub fn encode_base64(input: &[u8]) -> String {
    clipboard_image::encode_base64_payload(input)
}

pub fn encode_osc52(text: &str, in_tmux: bool) -> String {
    if text.len() > MAX_OSC52_RAW_BYTES {
        return String::new();
    }
    let b64 = crate::terminal::providers::sanitize_osc52_payload(&encode_base64(text.as_bytes()));
    if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{b64}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{b64}\x07")
    }
}

fn write_osc52_seq<W: Write>(writer: &mut W, seq: &str) -> Result<(), String> {
    writer
        .write_all(seq.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|err| format!("osc52: {err}"))
}

pub trait ClipboardPort: Send + Sync {
    fn copy(&self, text: &str) -> Result<String, String>;
    fn copy_osc52_only(&self, _text: &str) -> bool {
        false
    }
    fn copy_native_only(&self, text: &str) -> Result<String, String> {
        self.copy(text)
    }
    fn read_clipboard(&self) -> Result<String, String>;
    fn read_primary(&self) -> Result<String, String>;
    fn read_image(&self) -> Result<Option<grein_core::ImageAttachment>, String> {
        Ok(None)
    }
}

macro_rules! impl_clipboard_port_wrapper {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl<T: ClipboardPort + ?Sized> ClipboardPort for $ty {
                fn copy(&self, text: &str) -> Result<String, String> {
                    (**self).copy(text)
                }
                fn copy_osc52_only(&self, text: &str) -> bool {
                    (**self).copy_osc52_only(text)
                }
                fn copy_native_only(&self, text: &str) -> Result<String, String> {
                    (**self).copy_native_only(text)
                }
                fn read_clipboard(&self) -> Result<String, String> {
                    (**self).read_clipboard()
                }
                fn read_primary(&self) -> Result<String, String> {
                    (**self).read_primary()
                }
                fn read_image(&self) -> Result<Option<grein_core::ImageAttachment>, String> {
                    (**self).read_image()
                }
            }
        )+
    };
}

impl_clipboard_port_wrapper!(Arc<T>, Box<T>);

pub trait ClipboardWriterBackend: Send + Sync {
    fn name(&self) -> &str;
    fn write(&self, text: &str) -> Result<(), String>;
    fn is_fallback(&self) -> bool {
        false
    }
}

pub trait ClipboardReaderBackend: Send + Sync {
    fn name(&self) -> &str;
    fn read(&self) -> Result<String, String>;
}

enum Osc52Target {
    Stdout {
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
    },
    Sink {
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        sink: Arc<Mutex<Vec<u8>>>,
    },
}

pub struct Osc52Backend {
    target: Osc52Target,
}

impl Osc52Backend {
    pub fn from_env() -> Self {
        let env = TerminalEnv::from_env();
        Self::from_adapter_and_env(default_adapter(&env), env)
    }

    pub fn from_adapter(adapter: Arc<dyn TerminalAdapter>) -> Self {
        Self::from_adapter_and_env(adapter, TerminalEnv::from_env())
    }

    pub fn from_adapter_and_env(adapter: Arc<dyn TerminalAdapter>, env: TerminalEnv) -> Self {
        Self {
            target: Osc52Target::Stdout { adapter, env },
        }
    }

    pub fn with_sink(in_tmux: bool, sink: Arc<Mutex<Vec<u8>>>) -> Self {
        let env = if in_tmux {
            TerminalEnv::default().with_tmux("1")
        } else {
            TerminalEnv::default()
        };
        Self::with_adapter_env_and_sink(default_adapter(&env), env, sink)
    }

    pub fn with_adapter_and_sink(
        adapter: Arc<dyn TerminalAdapter>,
        sink: Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        Self::with_adapter_env_and_sink(adapter, TerminalEnv::default(), sink)
    }

    pub fn with_adapter_env_and_sink(
        adapter: Arc<dyn TerminalAdapter>,
        env: TerminalEnv,
        sink: Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        Self {
            target: Osc52Target::Sink { adapter, env, sink },
        }
    }
}

impl Default for Osc52Backend {
    fn default() -> Self {
        Self::from_env()
    }
}

impl ClipboardWriterBackend for Osc52Backend {
    fn name(&self) -> &str {
        "osc52"
    }

    fn write(&self, text: &str) -> Result<(), String> {
        if text.len() > MAX_OSC52_RAW_BYTES {
            return Err(format!(
                "osc52: payload exceeds {MAX_OSC52_RAW_BYTES} byte limit"
            ));
        }
        match &self.target {
            Osc52Target::Stdout { adapter, env } => {
                if !adapter.capabilities(env).osc52_clipboard {
                    return Err("osc52: unsupported by terminal".to_string());
                }
                if !std::io::stdout().is_terminal() {
                    return Err("osc52: stdout is not a terminal".to_string());
                }
                let b64 = crate::terminal::providers::sanitize_osc52_payload(&encode_base64(
                    text.as_bytes(),
                ));
                let seq = adapter.encode_osc52(&b64);
                let mut stdout = std::io::stdout().lock();
                write_osc52_seq(&mut stdout, &seq)
            }
            Osc52Target::Sink { adapter, env, sink } => {
                if !adapter.capabilities(env).osc52_clipboard {
                    return Err("osc52: unsupported by terminal".to_string());
                }
                let b64 = crate::terminal::providers::sanitize_osc52_payload(&encode_base64(
                    text.as_bytes(),
                ));
                let seq = adapter.encode_osc52(&b64);
                let mut guard = sink
                    .lock()
                    .map_err(|err| format!("osc52 sink lock: {err}"))?;
                write_osc52_seq(&mut *guard, &seq)
            }
        }
    }

    fn is_fallback(&self) -> bool {
        true
    }
}

const WSL_CLIP_FALLBACK: &str = "/mnt/c/Windows/System32/clip.exe";
const WSL_POWERSHELL_FALLBACK: &str =
    "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
const TEXT_CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(3);
const WSL_TEXT_CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandClipboardBackend {
    program: String,
    args: Vec<String>,
    fallback_program: Option<String>,
}

impl CommandClipboardBackend {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            fallback_program: None,
        }
    }

    pub fn with_fallback_program(mut self, fallback: impl Into<String>) -> Self {
        self.fallback_program = Some(fallback.into());
        self
    }
}

impl ClipboardWriterBackend for CommandClipboardBackend {
    fn name(&self) -> &str {
        &self.program
    }

    fn write(&self, text: &str) -> Result<(), String> {
        let arg_refs: Vec<&str> = self.args.iter().map(String::as_str).collect();
        try_clipboard_command_with_fallback(
            &self.program,
            self.fallback_program.as_deref(),
            &arg_refs,
            text,
        )
    }
}

impl ClipboardReaderBackend for CommandClipboardBackend {
    fn name(&self) -> &str {
        &self.program
    }

    fn read(&self) -> Result<String, String> {
        let arg_refs: Vec<&str> = self.args.iter().map(String::as_str).collect();
        try_clipboard_read_command_with_fallback(
            &self.program,
            self.fallback_program.as_deref(),
            &arg_refs,
        )
    }
}

#[derive(Clone)]
pub struct ChainedClipboardDriver {
    writers: Vec<Arc<dyn ClipboardWriterBackend>>,
    clipboard_readers: Vec<Arc<dyn ClipboardReaderBackend>>,
    primary_readers: Vec<Arc<dyn ClipboardReaderBackend>>,
    image_readers: Vec<Arc<dyn ClipboardImageReaderBackend>>,
    native_copy_lock: Arc<Mutex<()>>,
}

impl ChainedClipboardDriver {
    pub fn new(
        writers: Vec<Arc<dyn ClipboardWriterBackend>>,
        clipboard_readers: Vec<Arc<dyn ClipboardReaderBackend>>,
        primary_readers: Vec<Arc<dyn ClipboardReaderBackend>>,
    ) -> Self {
        Self {
            writers,
            clipboard_readers,
            primary_readers,
            image_readers: Vec::new(),
            native_copy_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn with_image_readers(
        mut self,
        image_readers: Vec<Arc<dyn ClipboardImageReaderBackend>>,
    ) -> Self {
        self.image_readers = image_readers;
        self
    }

    pub fn from_slices(
        writers: &[Arc<dyn ClipboardWriterBackend>],
        clipboard_readers: &[Arc<dyn ClipboardReaderBackend>],
        primary_readers: &[Arc<dyn ClipboardReaderBackend>],
    ) -> Self {
        Self::new(
            writers.to_vec(),
            clipboard_readers.to_vec(),
            primary_readers.to_vec(),
        )
    }

    pub fn for_platform(is_macos: bool, has_wayland: bool) -> Self {
        Self::for_platform_with_wsl(is_macos, has_wayland, false)
    }

    pub fn for_platform_with_wsl(is_macos: bool, has_wayland: bool, is_wsl: bool) -> Self {
        let mut writers: Vec<Arc<dyn ClipboardWriterBackend>> =
            vec![Arc::new(Osc52Backend::from_env())];
        for &(program, args) in native_clipboard_candidates(is_macos, has_wayland) {
            writers.push(Arc::new(CommandClipboardBackend::new(
                program,
                args.iter().copied(),
            )));
        }
        if !is_macos && is_wsl {
            writers.push(Arc::new(
                CommandClipboardBackend::new("clip.exe", std::iter::empty::<&str>())
                    .with_fallback_program(WSL_CLIP_FALLBACK),
            ));
        }

        let mut clipboard_readers = native_clipboard_read_candidates(is_macos, has_wayland)
            .iter()
            .map(|&(program, args)| {
                Arc::new(CommandClipboardBackend::new(program, args.iter().copied()))
                    as Arc<dyn ClipboardReaderBackend>
            })
            .collect::<Vec<_>>();
        if !is_macos && is_wsl {
            clipboard_readers.push(Arc::new(
                CommandClipboardBackend::new(
                    "powershell.exe",
                    [
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); Get-Clipboard -Raw",
                    ],
                )
                .with_fallback_program(WSL_POWERSHELL_FALLBACK),
            ));
        }

        let primary_readers = native_primary_read_candidates(is_macos, has_wayland)
            .iter()
            .map(|&(program, args)| {
                Arc::new(CommandClipboardBackend::new(program, args.iter().copied()))
                    as Arc<dyn ClipboardReaderBackend>
            })
            .collect::<Vec<_>>();

        let image_readers = native_image_readers_for_env(is_macos, has_wayland, is_wsl);

        Self::new(writers, clipboard_readers, primary_readers).with_image_readers(image_readers)
    }

    pub fn writer_names(&self) -> Vec<&str> {
        self.writers.iter().map(|w| w.name()).collect()
    }

    pub fn clipboard_reader_names(&self) -> Vec<&str> {
        self.clipboard_readers.iter().map(|r| r.name()).collect()
    }

    pub fn primary_reader_names(&self) -> Vec<&str> {
        self.primary_readers.iter().map(|r| r.name()).collect()
    }

    pub fn image_reader_names(&self) -> Vec<&str> {
        self.image_readers.iter().map(|r| r.name()).collect()
    }
}

impl Default for ChainedClipboardDriver {
    fn default() -> Self {
        Self::for_platform_with_wsl(
            cfg!(target_os = "macos"),
            has_wayland_display(),
            is_wsl_env(),
        )
    }
}

impl ClipboardPort for ChainedClipboardDriver {
    fn copy(&self, text: &str) -> Result<String, String> {
        let mut fallback_success: Option<String> = None;
        let mut fallback_errors = Vec::new();
        let mut errors = Vec::new();

        for writer in &self.writers {
            match writer.write(text) {
                Ok(()) => {
                    if writer.is_fallback() {
                        if fallback_success.is_none() {
                            fallback_success = Some(writer.name().to_string());
                        }
                    } else {
                        return Ok(writer.name().to_string());
                    }
                }
                Err(err) => {
                    if writer.is_fallback() {
                        fallback_errors.push(err);
                    } else {
                        errors.push(err);
                    }
                }
            }
        }

        if let Some(name) = fallback_success {
            Ok(name)
        } else if !errors.is_empty() {
            Err(errors.join("; "))
        } else if !fallback_errors.is_empty() {
            Err(fallback_errors.join("; "))
        } else {
            Err("no clipboard backend available".to_string())
        }
    }

    fn copy_osc52_only(&self, text: &str) -> bool {
        let mut any_ok = false;
        for writer in self.writers.iter().filter(|w| w.is_fallback()) {
            if writer.write(text).is_ok() {
                any_ok = true;
            }
        }
        any_ok
    }

    fn copy_native_only(&self, text: &str) -> Result<String, String> {
        let _guard = self.native_copy_lock.lock().ok();
        let mut errors = Vec::new();
        for writer in self.writers.iter().filter(|w| !w.is_fallback()) {
            match writer.write(text) {
                Ok(()) => return Ok(writer.name().to_string()),
                Err(err) => errors.push(err),
            }
        }
        if !errors.is_empty() {
            Err(errors.join("; "))
        } else {
            Err("no clipboard backend available".to_string())
        }
    }

    fn read_clipboard(&self) -> Result<String, String> {
        read_with_backends(&self.clipboard_readers)
    }

    fn read_primary(&self) -> Result<String, String> {
        read_with_backends(&self.primary_readers)
    }

    fn read_image(&self) -> Result<Option<grein_core::ImageAttachment>, String> {
        read_image_with_backends(&self.image_readers)
    }
}

fn read_with_backends(readers: &[Arc<dyn ClipboardReaderBackend>]) -> Result<String, String> {
    let mut errors = Vec::new();
    let mut saw_empty = false;
    for (idx, reader) in readers.iter().enumerate() {
        match reader.read() {
            Ok(text) if !text.is_empty() => return Ok(text),
            Ok(text) => {
                let has_wsl_fallback_ahead = readers[idx + 1..]
                    .iter()
                    .any(|next| next.name() == "powershell.exe");
                if !has_wsl_fallback_ahead {
                    return Ok(text);
                }
                saw_empty = true;
            }
            Err(err) => errors.push(err),
        }
    }

    if saw_empty {
        Ok(String::new())
    } else if errors.is_empty() {
        Err("no clipboard backend available".to_string())
    } else {
        Err(errors.join("; "))
    }
}

fn has_wayland_display() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn native_clipboard_candidates(
    is_macos: bool,
    has_wayland: bool,
) -> &'static [(&'static str, &'static [&'static str])] {
    if is_macos {
        &[("pbcopy", &[])]
    } else if has_wayland {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    } else {
        &[
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    }
}

fn native_clipboard_read_candidates(
    is_macos: bool,
    has_wayland: bool,
) -> &'static [(&'static str, &'static [&'static str])] {
    if is_macos {
        &[("pbpaste", &[])]
    } else if has_wayland {
        &[
            ("wl-paste", &["--no-newline", "--type", "text/plain"]),
            ("xclip", &["-o", "-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    } else {
        &[
            ("xclip", &["-o", "-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    }
}

fn native_primary_read_candidates(
    is_macos: bool,
    has_wayland: bool,
) -> &'static [(&'static str, &'static [&'static str])] {
    if is_macos {
        &[("pbpaste", &[])]
    } else if has_wayland {
        &[
            (
                "wl-paste",
                &["--primary", "--no-newline", "--type", "text/plain"],
            ),
            ("xclip", &["-o", "-selection", "primary"]),
            ("xsel", &["--primary", "--output"]),
        ]
    } else {
        &[
            ("xclip", &["-o", "-selection", "primary"]),
            ("xsel", &["--primary", "--output"]),
        ]
    }
}

fn text_command_timeout(program: &str) -> Duration {
    let lower = program.to_ascii_lowercase();
    if lower.ends_with("powershell.exe") || lower.ends_with("clip.exe") {
        WSL_TEXT_CLIPBOARD_TIMEOUT
    } else {
        TEXT_CLIPBOARD_TIMEOUT
    }
}

fn run_command_with_fallback<T, F>(
    program: &str,
    fallback_program: Option<&str>,
    mut run: F,
) -> Result<T, String>
where
    F: FnMut(&str, Duration) -> io::Result<T>,
{
    match run(program, text_command_timeout(program)) {
        Ok(out) => Ok(out),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Some(fallback) = fallback_program {
                run(fallback, text_command_timeout(fallback))
                    .map_err(|fb_err| format!("{program}: {fb_err}"))
            } else {
                Err(format!("{program}: {err}"))
            }
        }
        Err(err) => Err(format!("{program}: {err}")),
    }
}

fn run_text_command_with_fallback(
    program: &str,
    fallback_program: Option<&str>,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
) -> Result<CommandOutput, String> {
    run_command_with_fallback(program, fallback_program, |bin, timeout| {
        clipboard_image::run_command_with_timeout(bin, args, stdin_bytes, timeout)
    })
}

fn format_text_command_exit_error(program: &str, output: &CommandOutput) -> String {
    let status = output.exit_code.map_or_else(
        || "signal".to_string(),
        |code| format!("exit status: {code}"),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let snippet: String = stderr
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if snippet.is_empty() {
        format!("{program} exited with {status}")
    } else {
        format!("{program} exited with {status}: {snippet}")
    }
}

fn is_clip_exe(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    lower == "clip.exe" || lower.ends_with("/clip.exe") || lower.ends_with("\\clip.exe")
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn run_write_command_with_fallback(
    program: &str,
    fallback_program: Option<&str>,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
) -> Result<std::process::ExitStatus, String> {
    run_command_with_fallback(program, fallback_program, |bin, timeout| {
        clipboard_image::run_write_command_with_timeout(bin, args, stdin_bytes, timeout)
    })
}

fn try_clipboard_command_with_fallback(
    program: &str,
    fallback_program: Option<&str>,
    args: &[&str],
    text: &str,
) -> Result<(), String> {
    let utf16_buf;
    let stdin_bytes = if is_clip_exe(program) || fallback_program.is_some_and(is_clip_exe) {
        utf16_buf = encode_utf16le_with_bom(text);
        utf16_buf.as_slice()
    } else {
        text.as_bytes()
    };
    let status =
        run_write_command_with_fallback(program, fallback_program, args, Some(stdin_bytes))?;
    if status.success() {
        Ok(())
    } else {
        let code = status
            .code()
            .map_or_else(|| "signal".to_string(), |c| format!("exit status: {c}"));
        Err(format!("{program} exited with {code}"))
    }
}

fn try_clipboard_read_command_with_fallback(
    program: &str,
    fallback_program: Option<&str>,
    args: &[&str],
) -> Result<String, String> {
    let output = run_text_command_with_fallback(program, fallback_program, args, None)?;
    if output.status_success {
        String::from_utf8(output.stdout).map_err(|err| format!("{program} utf8: {err}"))
    } else {
        Err(format_text_command_exit_error(program, &output))
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<String, String> {
    ChainedClipboardDriver::default().copy(text)
}

pub fn read_from_clipboard() -> Result<String, String> {
    ChainedClipboardDriver::default().read_clipboard()
}

pub fn read_primary_selection() -> Result<String, String> {
    ChainedClipboardDriver::default().read_primary()
}

pub fn read_image_from_clipboard() -> Result<Option<grein_core::ImageAttachment>, String> {
    ChainedClipboardDriver::default().read_image()
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_image;
