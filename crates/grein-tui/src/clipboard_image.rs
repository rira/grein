use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use grein_core::ImageAttachment;

use crate::clipboard::encode_base64;

pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const POWERSHELL_COMMAND_TIMEOUT: Duration = Duration::from_secs(6);
const WSL_POWERSHELL_FALLBACK: &str =
    "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

const PREFERRED_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/webp",
    "image/gif",
    "image/bmp",
    "image/x-bmp",
    "image/x-ms-bmp",
    "image/tiff",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_success: bool,
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;
}

#[derive(Debug, Default)]
pub struct SystemCommandRunner;

fn command_timeout_for(program: &str) -> Duration {
    if program.to_ascii_lowercase().ends_with("powershell.exe") {
        POWERSHELL_COMMAND_TIMEOUT
    } else {
        DEFAULT_COMMAND_TIMEOUT
    }
}

fn spawn_stdin_writer(
    stdin: Option<ChildStdin>,
    stdin_bytes: Option<&[u8]>,
) -> Option<mpsc::Receiver<io::Result<()>>> {
    let bytes = stdin_bytes?.to_vec();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = if let Some(mut pipe) = stdin {
            pipe.write_all(&bytes).and_then(|()| pipe.flush())
        } else {
            Ok(())
        };
        let _ = tx.send(result);
    });
    Some(rx)
}

fn spawn_pipe_reader<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut reader) = pipe {
            let _ = reader.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

fn recv_pipe_until(rx: mpsc::Receiver<Vec<u8>>, deadline: Instant) -> Vec<u8> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return rx.try_recv().unwrap_or_default();
    }
    rx.recv_timeout(remaining).unwrap_or_default()
}

fn wait_child_until(
    child: &mut Child,
    deadline: Instant,
    timeout: Duration,
) -> io::Result<ExitStatus> {
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(status),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("timed out after {}s", timeout.as_secs()),
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn check_stdin_result(
    stdin_rx: Option<mpsc::Receiver<io::Result<()>>>,
    status: ExitStatus,
) -> io::Result<()> {
    if !status.success() {
        return Ok(());
    }
    if let Some(rx) = stdin_rx {
        if let Ok(Err(err)) = rx.recv_timeout(Duration::from_millis(50)) {
            if err.kind() != io::ErrorKind::BrokenPipe {
                return Err(err);
            }
        }
    }
    Ok(())
}

pub(crate) fn run_write_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> io::Result<ExitStatus> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + timeout;
    let stdin_rx = spawn_stdin_writer(child.stdin.take(), stdin_bytes);
    let status = wait_child_until(&mut child, deadline, timeout)?;
    check_stdin_result(stdin_rx, status)?;
    Ok(status)
}

pub(crate) fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<CommandOutput, io::Error> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + timeout;
    let stdin_rx = spawn_stdin_writer(child.stdin.take(), stdin_bytes);
    let stdout_rx = spawn_pipe_reader(child.stdout.take());
    let stderr_rx = spawn_pipe_reader(child.stderr.take());

    let status = wait_child_until(&mut child, deadline, timeout)?;
    check_stdin_result(stdin_rx, status)?;

    let drain_deadline = Instant::now() + Duration::from_millis(100);
    let stdout = recv_pipe_until(stdout_rx, drain_deadline);
    let stderr = recv_pipe_until(stderr_rx, drain_deadline);

    Ok(CommandOutput {
        status_success: status.success(),
        exit_code: status.code(),
        stdout,
        stderr,
    })
}

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        run_command_with_timeout(program, args, None, command_timeout_for(program))
            .map_err(|err| format!("{program}: {err}"))
    }
}

pub trait ClipboardImageReaderBackend: Send + Sync {
    fn name(&self) -> &str;
    fn read_image(&self) -> Result<Option<ImageAttachment>, String>;
    fn stops_fallback_on_empty(&self) -> bool {
        false
    }
}

pub fn normalize_image_mime_type(mime: &str) -> String {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/x-bmp" | "image/x-ms-bmp" => "image/bmp".to_string(),
        "image/jpg" => "image/jpeg".to_string(),
        _ => base,
    }
}

pub fn detect_image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*") {
        Some("image/tiff")
    } else {
        None
    }
}

pub fn encode_image_attachment(bytes: &[u8]) -> Result<Option<ImageAttachment>, String> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(format!(
            "clipboard image exceeds 10 MiB limit ({} bytes)",
            bytes.len()
        ));
    }
    let Some(mime_type) = detect_image_mime_type(bytes) else {
        return Err("unsupported or invalid clipboard image bytes".to_string());
    };
    Ok(Some(ImageAttachment {
        mime_type: mime_type.to_string(),
        data_base64: encode_base64(bytes),
        label: None,
    }))
}

pub struct WaylandImageReaderBackend {
    runner: Arc<dyn CommandRunner>,
}

impl WaylandImageReaderBackend {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for WaylandImageReaderBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardImageReaderBackend for WaylandImageReaderBackend {
    fn name(&self) -> &str {
        "wl-paste"
    }

    fn stops_fallback_on_empty(&self) -> bool {
        true
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        read_mime_typed_clipboard_image(
            self.runner.as_ref(),
            "wl-paste",
            &["--list-types"],
            |mime| vec!["--no-newline", "--type", mime],
            &["nothing is copied", "no selection", "no suitable type"],
        )
    }
}

pub struct X11ImageReaderBackend {
    runner: Arc<dyn CommandRunner>,
}

impl X11ImageReaderBackend {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for X11ImageReaderBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardImageReaderBackend for X11ImageReaderBackend {
    fn name(&self) -> &str {
        "xclip"
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        read_mime_typed_clipboard_image(
            self.runner.as_ref(),
            "xclip",
            &["-selection", "clipboard", "-t", "TARGETS", "-o"],
            |mime| vec!["-selection", "clipboard", "-t", mime, "-o"],
            &["not available", "empty", "no owner"],
        )
    }
}

pub struct MacOsPngpasteBackend {
    runner: Arc<dyn CommandRunner>,
}

impl MacOsPngpasteBackend {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for MacOsPngpasteBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardImageReaderBackend for MacOsPngpasteBackend {
    fn name(&self) -> &str {
        "pngpaste"
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        run_direct_image_command(
            self.runner.as_ref(),
            "pngpaste",
            &["-"],
            &["no image data"],
        )
    }
}

pub struct MacOsOsascriptBackend {
    runner: Arc<dyn CommandRunner>,
}

impl MacOsOsascriptBackend {
    pub const SCRIPT: &'static str = "\
ObjC.import('AppKit');\n\
ObjC.import('Foundation');\n\
function writeBytes(data) {\n\
  if (data && !data.isNil()) {\n\
    $.NSFileHandle.fileHandleWithStandardOutput.writeData(data);\n\
    return true;\n\
  }\n\
  return false;\n\
}\n\
function writePngFromImage(img, pngType) {\n\
  if (!img || img.isNil()) return false;\n\
  var tiff = img.TIFFRepresentation;\n\
  if (!tiff || tiff.isNil()) return false;\n\
  var rep = $.NSBitmapImageRep.imageRepWithData(tiff);\n\
  if (!rep || rep.isNil()) return false;\n\
  var converted = rep.representationUsingTypeProperties(pngType, $.NSDictionary.dictionary);\n\
  return writeBytes(converted);\n\
}\n\
function run() {\n\
  var pb = $.NSPasteboard.generalPasteboard;\n\
  if (!pb || pb.isNil()) return;\n\
  const pngType = (typeof $.NSBitmapImageFileTypePNG === \"number\") ? $.NSBitmapImageFileTypePNG : 4;\n\
  var png = pb.dataForType('public.png');\n\
  if (writeBytes(png)) return;\n\
  var fileUrlStr = pb.stringForType('public.file-url');\n\
  if ((!fileUrlStr || fileUrlStr.isNil()) && $.NSPasteboardTypeFileURL) {\n\
    fileUrlStr = pb.stringForType($.NSPasteboardTypeFileURL);\n\
  }\n\
  if (fileUrlStr && !fileUrlStr.isNil()) {\n\
    var url = $.NSURL.URLWithString(fileUrlStr);\n\
    if (url && !url.isNil()) {\n\
      var scheme = url.scheme ? String(ObjC.unwrap(url.scheme) || '').toLowerCase() : '';\n\
      if (scheme === 'file') {\n\
        var path = url.path;\n\
        if (path && !path.isNil()) {\n\
          var ext = String(ObjC.unwrap(path.pathExtension) || '').toLowerCase();\n\
          if (/^(png|jpe?g|gif|webp|bmp|tiff?)$/.test(ext)) {\n\
            var fileData = $.NSData.dataWithContentsOfFile(path);\n\
            if (writeBytes(fileData)) return;\n\
          } else if (/^(heic|heif)$/.test(ext)) {\n\
            var fileImg = $.NSImage.alloc.initWithContentsOfFile(path);\n\
            if (writePngFromImage(fileImg, pngType)) return;\n\
          }\n\
        }\n\
      }\n\
    }\n\
  }\n\
  var tiff = pb.dataForType('public.tiff');\n\
  if (tiff && !tiff.isNil()) {\n\
    var rep = $.NSBitmapImageRep.imageRepWithData(tiff);\n\
    if (rep && !rep.isNil()) {\n\
      var converted = rep.representationUsingTypeProperties(pngType, $.NSDictionary.dictionary);\n\
      if (writeBytes(converted)) return;\n\
    }\n\
  }\n\
  var img = $.NSImage.alloc.initWithPasteboard(pb);\n\
  writePngFromImage(img, pngType);\n\
}";

    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for MacOsOsascriptBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardImageReaderBackend for MacOsOsascriptBackend {
    fn name(&self) -> &str {
        "osascript"
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        run_direct_image_command(
            self.runner.as_ref(),
            "osascript",
            &["-l", "JavaScript", "-e", Self::SCRIPT],
            &[],
        )
    }
}

pub struct WslPowershellImageReaderBackend {
    runner: Arc<dyn CommandRunner>,
}

impl WslPowershellImageReaderBackend {
    pub const SCRIPT: &'static str = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $img = [Windows.Forms.Clipboard]::GetImage(); if ($null -eq $img) { $files = [Windows.Forms.Clipboard]::GetFileDropList(); if ($null -ne $files -and $files.Count -ge 1 -and (Test-Path -LiteralPath $files[0] -PathType Leaf)) { try { $img = [System.Drawing.Image]::FromFile($files[0]) } catch { $img = $null } } }; if ($null -ne $img) { $ms = New-Object System.IO.MemoryStream; try { $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png); [Console]::Out.Write([Convert]::ToBase64String($ms.ToArray())) } finally { $ms.Dispose(); $img.Dispose() } }";

    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for WslPowershellImageReaderBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardImageReaderBackend for WslPowershellImageReaderBackend {
    fn name(&self) -> &str {
        "powershell.exe"
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        let args = [
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            Self::SCRIPT,
        ];
        let output = match self.runner.run("powershell.exe", &args) {
            Ok(out) => out,
            Err(err) if is_missing_binary_error(&err) => {
                self.runner.run(WSL_POWERSHELL_FALLBACK, &args)?
            }
            Err(err) => return Err(err),
        };
        if !output.status_success {
            return handle_non_zero_exit("powershell.exe", &output, &[]);
        }
        let encoded = String::from_utf8_lossy(&output.stdout);
        let cleaned: String = encoded.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        if cleaned.is_empty() {
            return Ok(None);
        }
        let bytes = decode_base64(&cleaned)?;
        encode_image_attachment(&bytes)
    }
}

pub fn is_wsl_from_env(distro: Option<&str>, interop: Option<&str>) -> bool {
    distro.is_some_and(|v| !v.is_empty()) || interop.is_some_and(|v| !v.is_empty())
}

pub fn is_wsl_from_env_and_kernel(
    distro: Option<&str>,
    interop: Option<&str>,
    kernel_release: Option<&str>,
) -> bool {
    is_wsl_from_env(distro, interop)
        || kernel_release.is_some_and(|release| {
            let lower = release.to_ascii_lowercase();
            lower.contains("microsoft") || lower.contains("wsl")
        })
}

pub fn is_wsl_env() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let distro = std::env::var("WSL_DISTRO_NAME").ok();
    let interop = std::env::var("WSL_INTEROP").ok();
    if is_wsl_from_env(distro.as_deref(), interop.as_deref()) {
        return true;
    }
    let kernel_release = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .or_else(|_| std::fs::read_to_string("/proc/version"))
        .ok();
    is_wsl_from_env_and_kernel(
        distro.as_deref(),
        interop.as_deref(),
        kernel_release.as_deref(),
    )
}

pub fn native_image_readers(
    is_macos: bool,
    has_wayland: bool,
) -> Vec<Arc<dyn ClipboardImageReaderBackend>> {
    native_image_readers_for_env(is_macos, has_wayland, false)
}

pub fn native_image_readers_for_env(
    is_macos: bool,
    has_wayland: bool,
    is_wsl: bool,
) -> Vec<Arc<dyn ClipboardImageReaderBackend>> {
    if is_macos {
        vec![
            Arc::new(MacOsPngpasteBackend::new()),
            Arc::new(MacOsOsascriptBackend::new()),
        ]
    } else {
        let mut readers: Vec<Arc<dyn ClipboardImageReaderBackend>> = if has_wayland {
            vec![
                Arc::new(WaylandImageReaderBackend::new()),
                Arc::new(X11ImageReaderBackend::new()),
            ]
        } else {
            vec![Arc::new(X11ImageReaderBackend::new())]
        };
        if is_wsl {
            readers.push(Arc::new(WslPowershellImageReaderBackend::new()));
        }
        readers
    }
}

pub fn read_image_with_backends(
    readers: &[Arc<dyn ClipboardImageReaderBackend>],
) -> Result<Option<ImageAttachment>, String> {
    let mut errors = Vec::new();
    let mut saw_no_image = false;
    let mut saw_wsl_no_image = false;

    for (idx, reader) in readers.iter().enumerate() {
        match reader.read_image() {
            Ok(Some(attachment)) => return Ok(Some(attachment)),
            Ok(None) => {
                if reader.name() == "powershell.exe" {
                    saw_wsl_no_image = true;
                }
                let has_wsl_fallback_ahead = readers[idx + 1..]
                    .iter()
                    .any(|next| next.name() == "powershell.exe");
                if !has_wsl_fallback_ahead
                    && (reader.stops_fallback_on_empty() || reader.name() == "wl-paste")
                    && errors.is_empty()
                {
                    return Ok(None);
                }
                saw_no_image = true;
            }
            Err(err) if is_image_validation_error(&err) => return Err(err),
            Err(err) => errors.push(err),
        }
    }

    if saw_wsl_no_image {
        return Ok(None);
    }

    let has_real_error = errors.iter().any(|e| !is_missing_binary_error(e));
    if !errors.is_empty() && (!saw_no_image || has_real_error) {
        Err(errors.join("; "))
    } else {
        Ok(None)
    }
}

fn is_missing_binary_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("no such file or directory")
        || lower.contains("not found")
        || lower.contains("os error 2")
}

pub(crate) fn is_image_validation_error(err: &str) -> bool {
    err.starts_with("clipboard image exceeds 10 MiB limit")
        || err == "unsupported or invalid clipboard image bytes"
        || err.starts_with("invalid clipboard base64")
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid clipboard base64 length".to_string());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for idx in (0..bytes.len()).step_by(4) {
        let chunk = [bytes[idx], bytes[idx + 1], bytes[idx + 2], bytes[idx + 3]];
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if i < 2 || (i == 2 && chunk[3] != b'=') || idx + 4 != bytes.len() {
                    return Err("invalid clipboard base64 padding".to_string());
                }
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("invalid clipboard base64 character".to_string()),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

fn read_mime_typed_clipboard_image<'a, F>(
    runner: &dyn CommandRunner,
    program: &str,
    list_args: &[&str],
    build_read_args: F,
    empty_stderr_markers: &[&str],
) -> Result<Option<ImageAttachment>, String>
where
    F: FnOnce(&'a str) -> Vec<&'a str>,
{
    let list_output = runner.run(program, list_args)?;
    if !list_output.status_success {
        return handle_non_zero_exit(program, &list_output, empty_stderr_markers);
    }

    let advertised = String::from_utf8_lossy(&list_output.stdout);
    let Some(chosen_mime) = select_preferred_image_mime(&advertised) else {
        return Ok(None);
    };

    let read_args = build_read_args(chosen_mime);
    let data_output = runner.run(program, &read_args)?;
    if !data_output.status_success {
        return handle_non_zero_exit(program, &data_output, empty_stderr_markers);
    }

    encode_image_attachment(&data_output.stdout)
}

fn run_direct_image_command(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    empty_stderr_markers: &[&str],
) -> Result<Option<ImageAttachment>, String> {
    let output = runner.run(program, args)?;
    if !output.status_success {
        return handle_non_zero_exit(program, &output, empty_stderr_markers);
    }

    encode_image_attachment(&output.stdout)
}

fn handle_non_zero_exit(
    program: &str,
    output: &CommandOutput,
    empty_stderr_markers: &[&str],
) -> Result<Option<ImageAttachment>, String> {
    let stderr_raw = String::from_utf8_lossy(&output.stderr);
    let stderr_trimmed = stderr_raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let stderr_lower = stderr_trimmed.to_ascii_lowercase();
    if empty_stderr_markers
        .iter()
        .any(|marker| stderr_lower.contains(marker))
    {
        return Ok(None);
    }
    let status = output
        .exit_code
        .map_or_else(|| "signal".to_string(), |code| format!("exit status: {code}"));
    if stderr_trimmed.is_empty() {
        Err(format!("{program} exited with {status}"))
    } else {
        let snippet: String = stderr_trimmed.chars().take(200).collect();
        Err(format!("{program} exited with {status}: {snippet}"))
    }
}

fn select_preferred_image_mime(advertised_types: &str) -> Option<&'static str> {
    let available: Vec<String> = advertised_types
        .lines()
        .map(|line| {
            line.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|mime| !mime.is_empty())
        .collect();

    PREFERRED_IMAGE_MIME_TYPES
        .iter()
        .copied()
        .find(|candidate| available.iter().any(|item| item == candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_osascript_accesses_tiff_representation_as_property_not_call() {
        assert!(MacOsOsascriptBackend::SCRIPT.contains("img.TIFFRepresentation"));
        assert!(!MacOsOsascriptBackend::SCRIPT.contains("img.TIFFRepresentation()"));
    }

    #[test]
    fn run_command_with_timeout_does_not_hang_on_daemonized_grandchild_holding_pipes() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let start = Instant::now();
            let res = run_command_with_timeout(
                "/bin/sh",
                &["-c", "(sleep 60) & exit 0"],
                None,
                Duration::from_secs(2),
            );
            let _ = tx.send((start.elapsed(), res));
        });
        let (elapsed, res) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("run_command_with_timeout hung on daemonized grandchild");
        let output = res.expect("shell command should exit 0");
        assert!(output.status_success);
        assert!(
            elapsed < Duration::from_secs(1),
            "expected < 1s return, took {elapsed:?}"
        );
    }

    #[test]
    fn run_write_command_with_timeout_does_not_hang_on_daemonized_grandchild() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let start = Instant::now();
            let res = run_write_command_with_timeout(
                "/bin/sh",
                &["-c", "(sleep 60) & exit 0"],
                Some(b"clipboard payload"),
                Duration::from_secs(2),
            );
            let _ = tx.send((start.elapsed(), res));
        });
        let (elapsed, res) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("run_write_command_with_timeout hung on daemonized grandchild");
        let status = res.expect("shell command should exit 0");
        assert!(status.success());
        assert!(
            elapsed < Duration::from_secs(1),
            "expected < 1s return, took {elapsed:?}"
        );
    }

    #[test]
    fn run_command_with_timeout_times_out_on_large_stalled_stdin() {
        let payload = vec![b'x'; 256 * 1024];
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let start = Instant::now();
            let res = run_command_with_timeout(
                "/bin/sh",
                &["-c", "sleep 10"],
                Some(&payload),
                Duration::from_millis(150),
            );
            let _ = tx.send((start.elapsed(), res));
        });
        let (elapsed, res) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("run_command_with_timeout hung writing >128 KiB stdin");
        let err = res.expect_err("stalled stdin reader must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            elapsed < Duration::from_secs(1),
            "expected < 1s timeout, took {elapsed:?}"
        );
    }
}
