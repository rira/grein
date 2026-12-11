use std::sync::Arc;

use grein_core::ImageAttachment;

use super::clipboard_image::{
    decode_base64, encode_image_attachment, handle_non_zero_exit, is_missing_binary_error,
    read_mime_typed_clipboard_image, run_direct_image_command, ClipboardImageReaderBackend,
    CommandRunner, SystemCommandRunner, WSL_POWERSHELL_FALLBACK,
};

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
  if (fileUrlStr && !fileUrlStr.isNil() && String(ObjC.unwrap(fileUrlStr) || '').length > 0) {\n\
    var url = $.NSURL.URLWithString(fileUrlStr);\n\
    if (url && !url.isNil()) {\n\
      var scheme = url.scheme ? String(ObjC.unwrap(url.scheme) || '').toLowerCase() : '';\n\
      if (scheme === 'file') {\n\
        var path = url.path;\n\
        if (path && !path.isNil()) {\n\
          var ext = String(ObjC.unwrap(path.pathExtension) || '').toLowerCase();\n\
          if (/^(png|jpe?g|gif|webp|bmp|tiff?)$/.test(ext)) {\n\
            var fileData = $.NSData.dataWithContentsOfFile(path);\n\
            writeBytes(fileData);\n\
            return;\n\
          } else if (/^(heic|heif)$/.test(ext)) {\n\
            var fileImg = $.NSImage.alloc.initWithContentsOfFile(path);\n\
            writePngFromImage(fileImg, pngType);\n\
            return;\n\
          }\n\
        }\n\
      }\n\
    }\n\
    return;\n\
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
