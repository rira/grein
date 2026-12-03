use std::process::{Command, Stdio};
use std::sync::Arc;

use grein_core::ImageAttachment;

use crate::clipboard::encode_base64;

pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 10 * 1024 * 1024;

const PREFERRED_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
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

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("{program}: {err}"))?;

        Ok(CommandOutput {
            status_success: output.status.success(),
            exit_code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

pub trait ClipboardImageReaderBackend: Send + Sync {
    fn name(&self) -> &str;
    fn read_image(&self) -> Result<Option<ImageAttachment>, String>;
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

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        read_mime_typed_clipboard_image(
            self.runner.as_ref(),
            "wl-paste",
            &["--list-types"],
            |mime| vec!["--type", mime],
            &["nothing is copied", "no selection"],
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
function run() {\n\
  var pb = $.NSPasteboard.generalPasteboard;\n\
  var png = pb.dataForType($('public.png'));\n\
  if (!png.isNil()) {\n\
    $.NSFileHandle.fileHandleWithStandardOutput.writeData(png);\n\
    return;\n\
  }\n\
  var tiff = pb.dataForType($('public.tiff'));\n\
  if (!tiff.isNil()) {\n\
    var rep = $.NSBitmapImageRep.imageRepWithData(tiff);\n\
    if (!rep.isNil()) {\n\
      var converted = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $());\n\
      if (!converted.isNil()) {\n\
        $.NSFileHandle.fileHandleWithStandardOutput.writeData(converted);\n\
      }\n\
    }\n\
  }\n\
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

pub fn native_image_readers(
    is_macos: bool,
    has_wayland: bool,
) -> Vec<Arc<dyn ClipboardImageReaderBackend>> {
    if is_macos {
        vec![
            Arc::new(MacOsPngpasteBackend::new()),
            Arc::new(MacOsOsascriptBackend::new()),
        ]
    } else if has_wayland {
        vec![
            Arc::new(WaylandImageReaderBackend::new()),
            Arc::new(X11ImageReaderBackend::new()),
        ]
    } else {
        vec![Arc::new(X11ImageReaderBackend::new())]
    }
}

pub fn read_image_with_backends(
    readers: &[Arc<dyn ClipboardImageReaderBackend>],
) -> Result<Option<ImageAttachment>, String> {
    let mut errors = Vec::new();
    let mut saw_no_image = false;

    for reader in readers {
        match reader.read_image() {
            Ok(Some(attachment)) => return Ok(Some(attachment)),
            Ok(None) => saw_no_image = true,
            Err(err) if is_image_validation_error(&err) => return Err(err),
            Err(err) => errors.push(err),
        }
    }

    if saw_no_image || errors.is_empty() {
        Ok(None)
    } else {
        Err(errors.join("; "))
    }
}

fn is_image_validation_error(err: &str) -> bool {
    err.starts_with("clipboard image exceeds 10 MiB limit")
        || err == "unsupported or invalid clipboard image bytes"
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
    let stderr_lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if empty_stderr_markers
        .iter()
        .any(|marker| stderr_lower.contains(marker))
    {
        return Ok(None);
    }
    let status = output
        .exit_code
        .map_or_else(|| "signal".to_string(), |code| format!("exit status: {code}"));
    Err(format!("{program} exited with {status}"))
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
