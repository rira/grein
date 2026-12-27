use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::ImageAttachment;
use grein_tui::app::{App, AppAction, FocusedPane, TuiServices};
use grein_tui::clipboard::{
    detect_image_mime_type, encode_base64, encode_image_attachment, is_wsl_from_env,
    is_wsl_from_env_and_kernel, native_image_readers_for_env, normalize_image_mime_type,
    read_image_with_backends, ChainedClipboardDriver, ClipboardImageReaderBackend, ClipboardPort,
    ClipboardReaderBackend, ClipboardWriterBackend, CommandClipboardBackend, CommandOutput,
    CommandRunner, MacOsOsascriptBackend, Osc52Backend, WaylandImageReaderBackend,
    WslPowershellImageReaderBackend, X11ImageReaderBackend,
};

struct ScriptedCall {
    expected_program: &'static str,
    expected_args: Vec<&'static str>,
    response: Result<CommandOutput, String>,
}

struct ScriptedCommandRunner {
    calls: Mutex<VecDeque<ScriptedCall>>,
    recorded: Mutex<Vec<(String, Vec<String>)>>,
}

impl ScriptedCommandRunner {
    fn new(calls: Vec<ScriptedCall>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(VecDeque::from(calls)),
            recorded: Mutex::new(Vec::new()),
        })
    }

    fn recorded(&self) -> Vec<(String, Vec<String>)> {
        self.recorded.lock().expect("lock recorded").clone()
    }
}

impl CommandRunner for ScriptedCommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.recorded.lock().expect("lock recorded").push((
            program.to_string(),
            args.iter().map(|s| (*s).to_string()).collect(),
        ));
        let next = self
            .calls
            .lock()
            .expect("lock calls")
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected command invocation: {program} {args:?}"));
        assert_eq!(program, next.expected_program);
        assert_eq!(args.to_vec(), next.expected_args);
        next.response
    }
}

fn ok_output(stdout: Vec<u8>) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        status_success: true,
        exit_code: Some(0),
        stdout,
        stderr: Vec::new(),
    })
}

fn err_output(exit_code: i32, stderr: &[u8]) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        status_success: false,
        exit_code: Some(exit_code),
        stdout: Vec::new(),
        stderr: stderr.to_vec(),
    })
}

struct RecordingImageReader {
    name: &'static str,
    called: Arc<AtomicBool>,
    result: Result<Option<ImageAttachment>, String>,
}

impl RecordingImageReader {
    fn boxed(
        name: &'static str,
        called: Arc<AtomicBool>,
        result: Result<Option<ImageAttachment>, String>,
    ) -> Arc<dyn ClipboardImageReaderBackend> {
        Arc::new(Self {
            name,
            called,
            result,
        })
    }
}

impl ClipboardImageReaderBackend for RecordingImageReader {
    fn name(&self) -> &str {
        self.name
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        self.called.store(true, Ordering::SeqCst);
        self.result.clone()
    }
}

struct BothTextAndImageClipboard {
    text_result: Result<String, String>,
    image_result: Result<Option<ImageAttachment>, String>,
    read_clipboard_called: AtomicBool,
}

impl BothTextAndImageClipboard {
    fn new(
        text_result: Result<String, String>,
        image_result: Result<Option<ImageAttachment>, String>,
    ) -> Self {
        Self {
            text_result,
            image_result,
            read_clipboard_called: AtomicBool::new(false),
        }
    }
}

impl ClipboardPort for BothTextAndImageClipboard {
    fn copy(&self, _text: &str) -> Result<String, String> {
        Ok("mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        self.read_clipboard_called.store(true, Ordering::SeqCst);
        self.text_result.clone()
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        self.image_result.clone()
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("grein-v091-{prefix}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct HomeEnvGuard {
    prev: Option<std::ffi::OsString>,
}

impl HomeEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", path);
        Self { prev }
    }
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        if let Some(ref val) = self.prev {
            std::env::set_var("HOME", val);
        } else {
            std::env::remove_var("HOME");
        }
    }
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
}

#[test]
fn detect_mime_and_normalization_cover_png_jpeg_gif_webp_bmp_tiff_and_aliases() {
    assert_eq!(
        detect_image_mime_type(b"\x89PNG\r\n\x1a\nIHDR"),
        Some("image/png")
    );
    assert_eq!(
        detect_image_mime_type(b"\xff\xd8\xff\xe0JFIF"),
        Some("image/jpeg")
    );
    assert_eq!(detect_image_mime_type(b"GIF87a\x01\x00"), Some("image/gif"));
    assert_eq!(detect_image_mime_type(b"GIF89a\x01\x00"), Some("image/gif"));
    assert_eq!(
        detect_image_mime_type(b"RIFF\x10\x00\x00\x00WEBPVP8 "),
        Some("image/webp")
    );
    assert_eq!(
        detect_image_mime_type(b"BM\x36\x00\x00\x00"),
        Some("image/bmp")
    );
    assert_eq!(
        detect_image_mime_type(b"II*\x00\x08\x00\x00\x00"),
        Some("image/tiff")
    );
    assert_eq!(
        detect_image_mime_type(b"MM\x00*\x00\x00\x00\x08"),
        Some("image/tiff")
    );
    assert_eq!(detect_image_mime_type(b"not an image"), None);

    assert_eq!(normalize_image_mime_type("image/x-bmp"), "image/bmp");
    assert_eq!(
        normalize_image_mime_type("IMAGE/X-MS-BMP; charset=binary"),
        "image/bmp"
    );
    assert_eq!(normalize_image_mime_type("image/jpg"), "image/jpeg");

    let bmp_bytes = b"BM\x24\x00\x00\x00\x00\x00".to_vec();
    let runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: ok_output(b"text/plain\nimage/x-bmp\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--no-newline", "--type", "image/x-bmp"],
            response: ok_output(bmp_bytes.clone()),
        },
    ]);
    let att = WaylandImageReaderBackend::with_runner(runner)
        .read_image()
        .expect("bmp ok")
        .expect("bmp att");
    assert_eq!(att.mime_type, "image/bmp");
    assert_eq!(att.data_base64, encode_base64(&bmp_bytes));

    let tiff_bytes = b"II*\x00\x08\x00\x00\x00tiff".to_vec();
    let jpg_bytes = b"\xff\xd8\xff\xe1jpg-payload".to_vec();
    let x11_runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "TARGETS", "-o"],
            response: ok_output(b"image/tiff\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "image/tiff", "-o"],
            response: ok_output(tiff_bytes.clone()),
        },
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "TARGETS", "-o"],
            response: ok_output(b"image/jpg\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "image/jpg", "-o"],
            response: ok_output(jpg_bytes.clone()),
        },
    ]);
    let x11 = X11ImageReaderBackend::with_runner(x11_runner);
    let tiff_att = x11.read_image().expect("tiff ok").expect("tiff att");
    assert_eq!(tiff_att.mime_type, "image/tiff");
    let jpg_att = x11.read_image().expect("jpg ok").expect("jpg att");
    assert_eq!(jpg_att.mime_type, "image/jpeg");
}

#[test]
fn macos_osascript_jxa_script_fixes_broken_nsdictionary_and_supports_nsimage_and_file_urls() {
    let script = MacOsOsascriptBackend::SCRIPT;
    assert!(script.contains("NSDictionary.dictionary"));
    assert!(script.contains("NSImage.alloc.initWithPasteboard"));
    assert!(script.contains("NSBitmapImageFileTypePNG"));
    assert!(script.contains("file-url"));
    assert!(script.contains("NSPasteboardTypeFileURL"));
    assert!(script.contains("img.TIFFRepresentation"));
    assert!(!script.contains("TIFFRepresentation()"));
    assert!(
        !script.contains("$()"),
        "broken $() must not appear in JXA script"
    );
}

#[test]
fn wayland_backend_passes_no_newline_handles_no_suitable_type_and_surfaces_stderr() {
    let png_bytes = b"\x89PNG\r\n\x1a\nwayland-test".to_vec();
    let runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: ok_output(b"image/png\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--no-newline", "--type", "image/png"],
            response: ok_output(png_bytes.clone()),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: err_output(1, b"No suitable type of content copied\n"),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: err_output(
                1,
                b"  Failed to connect to a Wayland server: Connection refused\n",
            ),
        },
    ]);
    let backend =
        WaylandImageReaderBackend::with_runner(Arc::clone(&runner) as Arc<dyn CommandRunner>);

    let att = backend.read_image().expect("ok").expect("png");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.data_base64, encode_base64(&png_bytes));
    assert!(runner.recorded()[1].1.contains(&"--no-newline".to_string()));

    assert_eq!(backend.read_image(), Ok(None));

    let err = backend.read_image().unwrap_err();
    assert!(
        err.contains("Connection refused"),
        "expected stderr in error: {err}"
    );
}

#[test]
fn read_image_fallback_chain_stops_on_wayland_none_and_falls_through_for_wslg() {
    let x11_called = Arc::new(AtomicBool::new(false));
    let wayland_ok_none =
        RecordingImageReader::boxed("wl-paste", Arc::new(AtomicBool::new(false)), Ok(None));
    let x11_guard = RecordingImageReader::boxed(
        "xclip",
        Arc::clone(&x11_called),
        Err("should not run".to_string()),
    );

    // Non-WSL Wayland chain stops immediately when wl-paste reports no image.
    assert_eq!(
        read_image_with_backends(&[wayland_ok_none.clone(), x11_guard]),
        Ok(None)
    );
    assert!(
        !x11_called.load(Ordering::SeqCst),
        "xclip must not run after non-WSL Wayland Ok(None)"
    );

    let sample_png = encode_image_attachment(b"\x89PNG\r\n\x1a\nwsl-fallback")
        .unwrap()
        .unwrap();
    let wsl_ok = RecordingImageReader::boxed(
        "powershell.exe",
        Arc::new(AtomicBool::new(false)),
        Ok(Some(sample_png.clone())),
    );
    let x11_empty =
        RecordingImageReader::boxed("xclip", Arc::new(AtomicBool::new(false)), Ok(None));
    // WSLg Wayland chain must continue past empty wl-paste/xclip to powershell.exe.
    assert_eq!(
        read_image_with_backends(&[wayland_ok_none, x11_empty.clone(), wsl_ok.clone()]),
        Ok(Some(sample_png.clone()))
    );

    let wl_err = RecordingImageReader::boxed(
        "wl-paste",
        Arc::new(AtomicBool::new(false)),
        Err("wl-paste exited with exit status: 1: Connection refused".to_string()),
    );
    let x11_err_called = Arc::new(AtomicBool::new(false));
    let x11_err = RecordingImageReader::boxed(
        "xclip",
        Arc::clone(&x11_err_called),
        Err("xclip exited with exit status: 1: Error: Can't open display: :0".to_string()),
    );
    assert_eq!(
        read_image_with_backends(&[wl_err.clone(), x11_err.clone(), wsl_ok]),
        Ok(Some(sample_png))
    );
    assert!(x11_err_called.load(Ordering::SeqCst));

    // Non-WSL Wayland connection error is preserved when no authoritative powershell.exe exists.
    let preserved = read_image_with_backends(&[wl_err.clone(), x11_empty]).unwrap_err();
    assert!(
        preserved.contains("Connection refused"),
        "primary Wayland connection error must be preserved without powershell.exe: {preserved}"
    );

    // On WSLg, dead Wayland/X11 sockets must not mask a clean Ok(None) from powershell.exe.
    let wsl_empty =
        RecordingImageReader::boxed("powershell.exe", Arc::new(AtomicBool::new(false)), Ok(None));
    assert_eq!(
        read_image_with_backends(&[wl_err, x11_err, wsl_empty]),
        Ok(None)
    );
}

#[test]
fn wsl_powershell_backend_and_platform_driver_registration() {
    let png_bytes = b"\x89PNG\r\n\x1a\nwsl-png".to_vec();
    let png_b64 = format!("{}\r\n", encode_base64(&png_bytes));
    let runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "powershell.exe",
            expected_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                WslPowershellImageReaderBackend::SCRIPT,
            ],
            response: ok_output(png_b64.into_bytes()),
        },
        ScriptedCall {
            expected_program: "powershell.exe",
            expected_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                WslPowershellImageReaderBackend::SCRIPT,
            ],
            response: ok_output(b"\r\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "powershell.exe",
            expected_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                WslPowershellImageReaderBackend::SCRIPT,
            ],
            response: err_output(1, b"  Access is denied  \n"),
        },
        ScriptedCall {
            expected_program: "powershell.exe",
            expected_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                WslPowershellImageReaderBackend::SCRIPT,
            ],
            response: Err("powershell.exe: No such file or directory (os error 2)".to_string()),
        },
        ScriptedCall {
            expected_program: "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
            expected_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                WslPowershellImageReaderBackend::SCRIPT,
            ],
            response: ok_output(encode_base64(&png_bytes).into_bytes()),
        },
    ]);

    let backend = WslPowershellImageReaderBackend::with_runner(runner);
    let att = backend.read_image().expect("ok").expect("png");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.data_base64, encode_base64(&png_bytes));

    assert_eq!(backend.read_image(), Ok(None));

    let err = backend.read_image().unwrap_err();
    assert!(err.contains("Access is denied"), "unexpected err: {err}");

    let fb_att = backend.read_image().expect("fallback ok").expect("png");
    assert_eq!(fb_att.mime_type, "image/png");

    assert!(!is_wsl_from_env(None, None));
    assert!(is_wsl_from_env(Some("NixOS"), None));
    assert!(is_wsl_from_env(None, Some("/run/WSL/1_interop")));
    assert!(is_wsl_from_env_and_kernel(
        None,
        None,
        Some("5.15.167.4-microsoft-standard-WSL2")
    ));
    assert!(!is_wsl_from_env_and_kernel(
        None,
        None,
        Some("6.12.0-generic")
    ));
    assert!(WslPowershellImageReaderBackend::SCRIPT.contains("GetFileDropList"));

    let wsl_driver = ChainedClipboardDriver::for_platform_with_wsl(false, true, true);
    assert_eq!(
        wsl_driver.writer_names(),
        vec!["osc52", "wl-copy", "xclip", "xsel", "clip.exe"]
    );
    assert_eq!(
        wsl_driver.clipboard_reader_names(),
        vec!["wl-paste", "xclip", "xsel", "powershell.exe"]
    );
    assert_eq!(
        wsl_driver.image_reader_names(),
        vec!["wl-paste", "xclip", "powershell.exe"]
    );
    assert_eq!(
        native_image_readers_for_env(false, false, true)
            .into_iter()
            .map(|r| r.name().to_string())
            .collect::<Vec<_>>(),
        vec!["xclip".to_string(), "powershell.exe".to_string()]
    );
}

#[test]
fn paste_from_clipboard_prefers_image_over_text_and_surfaces_empty_or_error_notice() {
    let png_att = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: encode_base64(b"\x89PNG\r\n\x1a\nboth"),
        label: None,
    };
    let both_clip = Arc::new(BothTextAndImageClipboard::new(
        Ok("https://example.com/screenshot.png".to_string()),
        Ok(Some(png_att.clone())),
    ));
    let mut app = App::with_services(
        TuiServices::default().with_clipboard(Arc::clone(&both_clip) as Arc<dyn ClipboardPort>),
    );
    app.set_focus(FocusedPane::Composer);

    assert!(app.handle_key_event(ctrl('v')));
    assert_eq!(app.composer.pending_attachments, vec![png_att.clone()]);
    assert!(
        app.composer_input().is_empty(),
        "text must not be pasted when image attached"
    );
    assert!(!both_clip.read_clipboard_called.load(Ordering::SeqCst));

    assert!(app.handle_key_event(alt('v')));
    assert_eq!(
        app.composer.pending_attachments,
        vec![png_att.clone(), png_att]
    );
    assert!(
        app.composer_input().is_empty(),
        "Alt+V must not insert literal 'v'"
    );

    let empty_clip = Arc::new(BothTextAndImageClipboard::new(Ok(String::new()), Ok(None)));
    app.services = TuiServices::default().with_clipboard(empty_clip);
    assert!(app.handle_key_event(ctrl('v')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Clipboard is empty")
    );

    let err_clip = Arc::new(BothTextAndImageClipboard::new(
        Err("xclip failed".to_string()),
        Err("wl-paste exited with exit status: 1: Connection refused".to_string()),
    ));
    app.services = TuiServices::default().with_clipboard(err_clip);
    assert!(app.handle_key_event(ctrl('v')));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Paste failed:") && n.contains("Connection refused")));
}

#[test]
fn handle_paste_event_attaches_local_image_paths_and_leaves_text_and_non_images_as_text() {
    let tmp = TempDirGuard::new("drop");
    let png_path = tmp.path.join("my shot.png");
    let jpg_path = tmp.path.join("photo one.jpg");
    let webp_path = tmp.path.join("frame two.webp");
    let bmp_path = tmp.path.join("screen cap.bmp");
    let tiff_path = tmp.path.join("scan doc.tif");
    let home_img_path = tmp.path.join("home_shot.png");
    let txt_path = tmp.path.join("notes.txt");
    let fake_png_path = tmp.path.join("fake.png");

    let png_bytes = b"\x89PNG\r\n\x1a\npayload";
    let jpg_bytes = b"\xff\xd8\xff\xe0payload";
    let webp_bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 ";
    let bmp_bytes = b"BM\x36\x00\x00\x00";
    let tiff_bytes = b"MM\x00*\x00\x00\x00\x08";

    fs::write(&png_path, png_bytes).unwrap();
    fs::write(&jpg_path, jpg_bytes).unwrap();
    fs::write(&webp_path, webp_bytes).unwrap();
    fs::write(&bmp_path, bmp_bytes).unwrap();
    fs::write(&tiff_path, tiff_bytes).unwrap();
    fs::write(&home_img_path, png_bytes).unwrap();
    fs::write(&txt_path, b"plain text file").unwrap();
    fs::write(&fake_png_path, b"not actually a png").unwrap();

    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);

    let single_quoted = format!("'{}'", png_path.display());
    assert!(app.handle_paste_event(&single_quoted));
    assert_eq!(app.composer.pending_attachments.len(), 1);
    assert_eq!(app.composer.pending_attachments[0].mime_type, "image/png");
    assert!(app.composer_input().is_empty());

    let double_quoted = format!("\"{}\"", jpg_path.display());
    assert!(app.handle_paste_event(&double_quoted));
    assert_eq!(app.composer.pending_attachments.len(), 2);
    assert_eq!(app.composer.pending_attachments[1].mime_type, "image/jpeg");

    let escaped = webp_path.display().to_string().replace(' ', "\\ ");
    assert!(app.handle_paste_event(&escaped));
    assert_eq!(app.composer.pending_attachments.len(), 3);
    assert_eq!(app.composer.pending_attachments[2].mime_type, "image/webp");

    let file_uri = format!(
        "file://{}",
        bmp_path.display().to_string().replace(' ', "%20")
    );
    assert!(app.handle_paste_event(&file_uri));
    assert_eq!(app.composer.pending_attachments.len(), 4);
    assert_eq!(app.composer.pending_attachments[3].mime_type, "image/bmp");

    let localhost_uri = format!(
        "file://localhost{}",
        tiff_path.display().to_string().replace(' ', "%20")
    );
    assert!(app.handle_paste_event(&localhost_uri));
    assert_eq!(app.composer.pending_attachments.len(), 5);
    assert_eq!(app.composer.pending_attachments[4].mime_type, "image/tiff");

    {
        let _home_guard = HomeEnvGuard::set(&tmp.path);
        assert!(app.handle_paste_event("~/home_shot.png"));
    }
    assert_eq!(app.composer.pending_attachments.len(), 6);
    assert_eq!(app.composer.pending_attachments[5].mime_type, "image/png");
    assert!(app.composer_input().is_empty());

    let txt_str = txt_path.display().to_string();
    assert!(app.handle_paste_event(&txt_str));
    assert_eq!(app.composer.pending_attachments.len(), 6);
    assert_eq!(app.composer_input(), txt_str);

    let mut app_text = App::new();
    app_text.set_focus(FocusedPane::Composer);
    let fake_str = fake_png_path.display().to_string();
    assert!(app_text.handle_paste_event(&fake_str));
    assert!(app_text.composer.pending_attachments.is_empty());
    assert_eq!(app_text.composer_input(), fake_str);

    let mut app_multi = App::new();
    app_multi.set_focus(FocusedPane::Composer);
    let multi = format!("{}\n{}", png_path.display(), jpg_path.display());
    assert!(app_multi.handle_paste_event(&multi));
    assert!(app_multi.composer.pending_attachments.is_empty());
    assert_eq!(app_multi.composer_input(), multi);
}

#[test]
fn command_clipboard_backend_read_write_and_daemonized_grandchild_no_hang() {
    let missing =
        CommandClipboardBackend::new("/nonexistent/grein-missing-clipboard-tool", ["--flag"]);
    assert!(missing.read().is_err());
    assert!(missing.write("payload").is_err());

    let failing = CommandClipboardBackend::new("false", std::iter::empty::<&str>());
    assert!(failing.read().unwrap_err().contains("exited with"));
    assert!(failing.write("payload").is_err());

    let empty_ok = CommandClipboardBackend::new("true", std::iter::empty::<&str>());
    assert_eq!(empty_ok.read(), Ok(String::new()));

    let text_ok = CommandClipboardBackend::new("sh", ["-c", "printf 'line1\\nline2'"]);
    assert_eq!(text_ok.read(), Ok("line1\nline2".to_string()));

    let bad_utf8 = CommandClipboardBackend::new("sh", ["-c", "printf '\\377'"]);
    assert!(bad_utf8.read().unwrap_err().contains("utf8"));

    let cat_ok = CommandClipboardBackend::new("cat", std::iter::empty::<&str>());
    assert!(cat_ok.write("payload").is_ok());

    let all_bytes: Vec<u8> = (0u8..=255).collect();
    let encoded = encode_base64(&all_bytes);
    assert_eq!(encoded.len(), 344);
    assert!(encoded
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'='));
    assert!(encoded.ends_with('='));

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let backend = CommandClipboardBackend::new("/bin/sh", ["-c", "(sleep 60) & exit 0"]);
        let res = backend.write("copied text");
        let _ = tx.send((start.elapsed(), res));
    });
    let (elapsed, res) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clipboard write hung on daemonized grandchild");
    res.expect("write should succeed");
    assert!(
        elapsed < Duration::from_secs(1),
        "expected < 1s return, took {elapsed:?}"
    );
}

struct RecordingNativeWriter {
    name: &'static str,
    calls: Arc<Mutex<Vec<String>>>,
}

impl ClipboardWriterBackend for RecordingNativeWriter {
    fn name(&self) -> &str {
        self.name
    }

    fn write(&self, text: &str) -> Result<(), String> {
        self.calls
            .lock()
            .expect("lock calls")
            .push(format!("{}:{text}", self.name));
        Ok(())
    }
}

#[test]
fn chained_driver_splits_osc52_only_and_native_only_cleanly() {
    let osc_sink = Arc::new(Mutex::new(Vec::new()));
    let native_calls = Arc::new(Mutex::new(Vec::new()));
    let driver = ChainedClipboardDriver::new(
        vec![
            Arc::new(Osc52Backend::with_sink(false, Arc::clone(&osc_sink)))
                as Arc<dyn ClipboardWriterBackend>,
            Arc::new(RecordingNativeWriter {
                name: "wl-copy",
                calls: Arc::clone(&native_calls),
            }),
        ],
        vec![],
        vec![],
    );

    assert!(driver.copy_osc52_only("hello"));
    assert_eq!(*osc_sink.lock().unwrap(), b"\x1b]52;c;aGVsbG8=\x07");
    assert!(native_calls.lock().unwrap().is_empty());

    osc_sink.lock().unwrap().clear();
    assert_eq!(driver.copy_native_only("hello"), Ok("wl-copy".to_string()));
    assert!(osc_sink.lock().unwrap().is_empty());
    assert_eq!(
        *native_calls.lock().unwrap(),
        vec!["wl-copy:hello".to_string()]
    );
}

struct BlockingCopyClipboard {
    copy_called: AtomicBool,
    release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl BlockingCopyClipboard {
    fn new(release_rx: std::sync::mpsc::Receiver<()>) -> Self {
        Self {
            copy_called: AtomicBool::new(false),
            release_rx: Mutex::new(Some(release_rx)),
        }
    }
}

impl ClipboardPort for BlockingCopyClipboard {
    fn copy(&self, _text: &str) -> Result<String, String> {
        self.copy_called.store(true, Ordering::SeqCst);
        if let Some(rx) = self.release_rx.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        Ok("blocking-mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok("async-pasted".to_string())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

#[test]
fn async_clipboard_flag_queues_actions_without_blocking_while_default_stays_sync() {
    let (_tx, rx) = std::sync::mpsc::channel();
    let blocked = Arc::new(BlockingCopyClipboard::new(rx));
    let mut async_app = App::with_services(
        TuiServices::default().with_clipboard(Arc::clone(&blocked) as Arc<dyn ClipboardPort>),
    );
    async_app.ui_prefs.async_clipboard = true;
    async_app.thread_store.active_transcript_md = "## Assistant\nhello async".to_string();

    let start = Instant::now();
    async_app.submit_composer_prompt("/:copy");
    assert!(start.elapsed() < Duration::from_millis(100));
    assert!(!blocked.copy_called.load(Ordering::SeqCst));
    assert_eq!(
        async_app.interaction.last_copied_text.as_deref(),
        Some("hello async")
    );
    assert!(async_app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::CopyToClipboard { kind, text, osc52_copied: false }
            if kind == "last reply" && text == "hello async"
    )));

    async_app.pending_actions.clear();
    assert!(async_app.handle_key_event(ctrl('v')));
    assert!(async_app.composer_input().is_empty());
    assert!(async_app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PasteClipboard {
            prefer_image: true,
            primary: false
        }
    )));

    let (sync_tx, sync_rx) = std::sync::mpsc::channel();
    sync_tx.send(()).unwrap();
    let sync_clip = Arc::new(BlockingCopyClipboard::new(sync_rx));
    let mut sync_app = App::with_services(
        TuiServices::default().with_clipboard(Arc::clone(&sync_clip) as Arc<dyn ClipboardPort>),
    );
    assert!(!sync_app.ui_prefs.async_clipboard);
    sync_app.thread_store.active_transcript_md = "## Assistant\nhello sync".to_string();
    sync_app.submit_composer_prompt("/:copy");
    assert!(sync_clip.copy_called.load(Ordering::SeqCst));
    assert_eq!(
        sync_app.interaction.status_notice.as_deref(),
        Some("Copied last reply (10 chars) via blocking-mock")
    );
    assert!(!sync_app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CopyToClipboard { .. })));
}

#[tokio::test]
async fn runner_executes_clipboard_copy_off_main_ui_loop_without_blocking_input() {
    use grein_tui::engine_port::{
        HydratedSession, HydratedThread, HydratedTurn, TuiEngineEvent, TuiEnginePort,
    };
    use grein_tui::runner::run_with_engine_events_and_services;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use tokio::sync::mpsc;

    struct MinimalEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for MinimalEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-1".to_string(),
                threads: vec![HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    turns: vec![HydratedTurn {
                        id: "turn-1".to_string(),
                        role: "Assistant".to_string(),
                        content: "non-blocking-payload".to_string(),
                    }],
                    agent_provider: None,
                    ..HydratedThread::default()
                }],
            })
        }

        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> std::io::Result<()> {
            Ok(())
        }

        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> std::io::Result<String> {
            Ok("t-2".to_string())
        }

        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> std::io::Result<()> {
            Ok(())
        }

        async fn resolve_permission(
            &self,
            _request_id: &str,
            _approved: bool,
        ) -> std::io::Result<()> {
            Ok(())
        }

        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
    }

    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let clip = Arc::new(BlockingCopyClipboard::new(release_rx));
    let services =
        TuiServices::default().with_clipboard(Arc::clone(&clip) as Arc<dyn ClipboardPort>);
    let engine: Arc<dyn TuiEnginePort> = Arc::new(MinimalEngine);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    for ch in "/:copy".chars() {
        key_tx
            .send(Event::Key(KeyEvent::new(
                KeyCode::Char(ch),
                KeyModifiers::NONE,
            )))
            .unwrap();
    }
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .unwrap();
    key_tx.send(Event::Key(ctrl('g'))).unwrap();
    key_tx.send(Event::Key(ctrl('c'))).unwrap();
    drop(key_tx);

    let start = Instant::now();
    let _ = release_tx;
    run_with_engine_events_and_services(&mut terminal, App::new(), engine, services, key_rx)
        .await
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "runner must not hang on blocked clipboard copy, took {:?}",
        start.elapsed()
    );
}
