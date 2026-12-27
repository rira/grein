use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use grein_core::ImageAttachment;
use grein_tui::clipboard::{
    detect_image_mime_type, encode_base64, encode_image_attachment, ChainedClipboardDriver,
    ClipboardImageReaderBackend, ClipboardPort, CommandOutput, CommandRunner,
    MacOsOsascriptBackend, MacOsPngpasteBackend, WaylandImageReaderBackend, X11ImageReaderBackend,
    MAX_CLIPBOARD_IMAGE_BYTES,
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
        let actual_args: Vec<&str> = args.to_vec();
        assert_eq!(actual_args, next.expected_args);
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

struct StaticImageReader {
    name: &'static str,
    result: Result<Option<ImageAttachment>, String>,
}

impl StaticImageReader {
    fn ok_some(
        name: &'static str,
        attachment: ImageAttachment,
    ) -> Arc<dyn ClipboardImageReaderBackend> {
        Arc::new(Self {
            name,
            result: Ok(Some(attachment)),
        })
    }

    fn ok_none(name: &'static str) -> Arc<dyn ClipboardImageReaderBackend> {
        Arc::new(Self {
            name,
            result: Ok(None),
        })
    }

    fn err(name: &'static str, msg: &str) -> Arc<dyn ClipboardImageReaderBackend> {
        Arc::new(Self {
            name,
            result: Err(msg.to_string()),
        })
    }
}

impl ClipboardImageReaderBackend for StaticImageReader {
    fn name(&self) -> &str {
        self.name
    }

    fn read_image(&self) -> Result<Option<ImageAttachment>, String> {
        self.result.clone()
    }
}

struct DefaultOnlyPort;

impl ClipboardPort for DefaultOnlyPort {
    fn copy(&self, _text: &str) -> Result<String, String> {
        Ok("noop".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

#[test]
fn test_clipboard_port_default_read_image_returns_none_and_arc_box_forward() {
    let port = DefaultOnlyPort;
    assert_eq!(port.read_image(), Ok(None));

    let sample = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: encode_base64(b"\x89PNG\r\n\x1a\npayload"),
        label: None,
    };

    let driver = ChainedClipboardDriver::new(vec![], vec![], vec![])
        .with_image_readers(vec![StaticImageReader::ok_some("mock", sample.clone())]);

    let arc_port: Arc<dyn ClipboardPort> = Arc::new(driver.clone());
    assert_eq!(arc_port.read_image(), Ok(Some(sample.clone())));

    let box_port: Box<dyn ClipboardPort> = Box::new(driver);
    assert_eq!(box_port.read_image(), Ok(Some(sample)));
}

#[test]
fn test_detect_image_magic_bytes_for_supported_and_invalid_formats() {
    let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    let jpeg = b"\xff\xd8\xff\xe0\x00\x10JFIF";
    let gif87 = b"GIF87a\x01\x00";
    let gif89 = b"GIF89a\x01\x00";
    let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ";

    assert_eq!(detect_image_mime_type(png), Some("image/png"));
    assert_eq!(detect_image_mime_type(jpeg), Some("image/jpeg"));
    assert_eq!(detect_image_mime_type(gif87), Some("image/gif"));
    assert_eq!(detect_image_mime_type(gif89), Some("image/gif"));
    assert_eq!(detect_image_mime_type(webp), Some("image/webp"));

    assert_eq!(detect_image_mime_type(b""), None);
    assert_eq!(detect_image_mime_type(b"hello world"), None);
    assert_eq!(detect_image_mime_type(b"\x89PNG\r\n"), None);
    assert_eq!(detect_image_mime_type(b"RIFF\x00\x00\x00\x00WAVE"), None);
    assert_eq!(detect_image_mime_type(b"GIF88a"), None);
}

#[test]
fn test_encode_image_attachment_rfc4648_base64_and_10mib_limit() {
    assert_eq!(MAX_CLIPBOARD_IMAGE_BYTES, 10 * 1024 * 1024);
    assert_eq!(encode_image_attachment(b""), Ok(None));

    let png = b"\x89PNG\r\n\x1a\nfoobar";
    let encoded = encode_image_attachment(png)
        .expect("valid png")
        .expect("some attachment");
    assert_eq!(encoded.mime_type, "image/png");
    assert_eq!(encoded.data_base64, encode_base64(png));
    assert_eq!(encoded.data_base64, "iVBORw0KGgpmb29iYXI=");
    assert_eq!(encoded.label, None);

    let mut exact_limit = b"\x89PNG\r\n\x1a\n".to_vec();
    exact_limit.resize(MAX_CLIPBOARD_IMAGE_BYTES, 0xAB);
    let exact_result = encode_image_attachment(&exact_limit);
    assert!(exact_result.is_ok());
    assert!(exact_result.unwrap().is_some());

    let mut over_limit = b"\x89PNG\r\n\x1a\n".to_vec();
    over_limit.resize(MAX_CLIPBOARD_IMAGE_BYTES + 1, 0xAB);
    let over_err = encode_image_attachment(&over_limit).unwrap_err();
    assert!(over_err.contains("10 MiB"), "unexpected error: {over_err}");

    let invalid_err = encode_image_attachment(b"plain text not an image").unwrap_err();
    assert!(
        invalid_err.contains("unsupported") || invalid_err.contains("invalid"),
        "unexpected error: {invalid_err}"
    );
}

#[test]
fn test_encode_base64_rfc4648_matches_known_image_prefixes() {
    assert_eq!(encode_base64(b"\x89PNG\r\n\x1a\n"), "iVBORw0KGgo=");
    assert_eq!(encode_base64(b"\xff\xd8\xff"), "/9j/");
    assert_eq!(encode_base64(b"GIF89a"), "R0lGODlh");
    assert_eq!(
        encode_base64(b"RIFF\x00\x00\x00\x00WEBP"),
        "UklGRgAAAABXRUJQ"
    );
}

#[test]
fn test_for_platform_registers_expected_image_readers() {
    let mac = ChainedClipboardDriver::for_platform(true, false);
    assert_eq!(mac.image_reader_names(), vec!["pngpaste", "osascript"]);

    let wayland = ChainedClipboardDriver::for_platform(false, true);
    assert_eq!(wayland.image_reader_names(), vec!["wl-paste", "xclip"]);

    let x11 = ChainedClipboardDriver::for_platform(false, false);
    assert_eq!(x11.image_reader_names(), vec!["xclip"]);
}

#[test]
fn test_wayland_backend_selects_preferred_image_type_and_handles_text_or_empty() {
    let png_bytes = b"\x89PNG\r\n\x1a\nwayland-png".to_vec();
    let runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: ok_output(b"text/plain;charset=utf-8\nimage/jpeg\nimage/png\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--no-newline", "--type", "image/png"],
            response: ok_output(png_bytes.clone()),
        },
    ]);
    let backend =
        WaylandImageReaderBackend::with_runner(Arc::clone(&runner) as Arc<dyn CommandRunner>);
    let attachment = backend.read_image().expect("read ok").expect("some image");
    assert_eq!(attachment.mime_type, "image/png");
    assert_eq!(attachment.data_base64, encode_base64(&png_bytes));
    assert_eq!(runner.recorded().len(), 2);

    let webp_bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec();
    let webp_runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--list-types"],
            response: ok_output(b"image/gif\nimage/webp\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "wl-paste",
            expected_args: vec!["--no-newline", "--type", "image/webp"],
            response: ok_output(webp_bytes.clone()),
        },
    ]);
    let webp_backend = WaylandImageReaderBackend::with_runner(webp_runner);
    let webp_att = webp_backend.read_image().expect("ok").expect("webp");
    assert_eq!(webp_att.mime_type, "image/webp");
    assert_eq!(webp_att.data_base64, encode_base64(&webp_bytes));

    let text_only_runner = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "wl-paste",
        expected_args: vec!["--list-types"],
        response: ok_output(b"text/plain;charset=utf-8\nUTF8_STRING\n".to_vec()),
    }]);
    let text_backend = WaylandImageReaderBackend::with_runner(
        Arc::clone(&text_only_runner) as Arc<dyn CommandRunner>
    );
    assert_eq!(text_backend.read_image(), Ok(None));
    assert_eq!(text_only_runner.recorded().len(), 1);

    let empty_runner = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "wl-paste",
        expected_args: vec!["--list-types"],
        response: err_output(1, b"Nothing is copied\n"),
    }]);
    let empty_backend = WaylandImageReaderBackend::with_runner(empty_runner);
    assert_eq!(empty_backend.read_image(), Ok(None));
}

#[test]
fn test_x11_backend_targets_selection_fallback_and_text_only_none() {
    let jpeg_bytes = b"\xff\xd8\xff\xe0x11-jpeg".to_vec();
    let runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "TARGETS", "-o"],
            response: ok_output(b"TARGETS\nUTF8_STRING\nimage/jpeg\n".to_vec()),
        },
        ScriptedCall {
            expected_program: "xclip",
            expected_args: vec!["-selection", "clipboard", "-t", "image/jpeg", "-o"],
            response: ok_output(jpeg_bytes.clone()),
        },
    ]);
    let backend = X11ImageReaderBackend::with_runner(runner);
    let att = backend.read_image().expect("ok").expect("jpeg");
    assert_eq!(att.mime_type, "image/jpeg");
    assert_eq!(att.data_base64, encode_base64(&jpeg_bytes));

    let text_only = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "xclip",
        expected_args: vec!["-selection", "clipboard", "-t", "TARGETS", "-o"],
        response: ok_output(b"TARGETS\nSTRING\nUTF8_STRING\ntext/plain\n".to_vec()),
    }]);
    let text_backend = X11ImageReaderBackend::with_runner(text_only);
    assert_eq!(text_backend.read_image(), Ok(None));

    let empty_x11 = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "xclip",
        expected_args: vec!["-selection", "clipboard", "-t", "TARGETS", "-o"],
        response: err_output(1, b"Error: target TARGETS not available\n"),
    }]);
    let empty_backend = X11ImageReaderBackend::with_runner(empty_x11);
    assert_eq!(empty_backend.read_image(), Ok(None));
}

#[test]
fn test_macos_backends_pngpaste_and_osascript_appkit_fallback() {
    let png_bytes = b"\x89PNG\r\n\x1a\nmac-png".to_vec();
    let pngpaste_runner = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "pngpaste",
        expected_args: vec!["-"],
        response: ok_output(png_bytes.clone()),
    }]);
    let pngpaste_backend = MacOsPngpasteBackend::with_runner(pngpaste_runner);
    let att = pngpaste_backend.read_image().expect("ok").expect("png");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.data_base64, encode_base64(&png_bytes));

    let pngpaste_empty_runner = ScriptedCommandRunner::new(vec![ScriptedCall {
        expected_program: "pngpaste",
        expected_args: vec!["-"],
        response: err_output(1, b"pngpaste: No image data found on the clipboard\n"),
    }]);
    let pngpaste_empty = MacOsPngpasteBackend::with_runner(pngpaste_empty_runner);
    assert_eq!(pngpaste_empty.read_image(), Ok(None));

    let osascript_runner = ScriptedCommandRunner::new(vec![
        ScriptedCall {
            expected_program: "osascript",
            expected_args: vec!["-l", "JavaScript", "-e", MacOsOsascriptBackend::SCRIPT],
            response: ok_output(png_bytes.clone()),
        },
        ScriptedCall {
            expected_program: "osascript",
            expected_args: vec!["-l", "JavaScript", "-e", MacOsOsascriptBackend::SCRIPT],
            response: ok_output(Vec::new()),
        },
    ]);
    let osascript_backend = MacOsOsascriptBackend::with_runner(osascript_runner);
    let osa_att = osascript_backend.read_image().expect("ok").expect("png");
    assert_eq!(osa_att.mime_type, "image/png");
    assert_eq!(osa_att.data_base64, encode_base64(&png_bytes));
    assert_eq!(osascript_backend.read_image(), Ok(None));

    assert!(MacOsOsascriptBackend::SCRIPT.contains("NSPasteboard"));
    assert!(MacOsOsascriptBackend::SCRIPT.contains("public.png"));
    assert!(MacOsOsascriptBackend::SCRIPT.contains("public.tiff"));
    assert!(MacOsOsascriptBackend::SCRIPT.contains("NSBitmapImageRep"));
}

#[test]
fn test_chained_driver_image_fallback_preserves_none_and_size_errors() {
    let gif_att = ImageAttachment {
        mime_type: "image/gif".to_string(),
        data_base64: encode_base64(b"GIF89a\x01\x00"),
        label: None,
    };

    let fallback_to_second = ChainedClipboardDriver::new(vec![], vec![], vec![])
        .with_image_readers(vec![
            StaticImageReader::err("pngpaste", "pngpaste: No such file or directory"),
            StaticImageReader::ok_some("osascript", gif_att.clone()),
        ]);
    assert_eq!(fallback_to_second.read_image(), Ok(Some(gif_att)));

    let text_then_missing_secondary = ChainedClipboardDriver::new(vec![], vec![], vec![])
        .with_image_readers(vec![
            StaticImageReader::ok_none("wl-paste"),
            StaticImageReader::err("xclip", "xclip: No such file or directory"),
        ]);
    assert_eq!(text_then_missing_secondary.read_image(), Ok(None));

    let size_limit_propagates = ChainedClipboardDriver::new(vec![], vec![], vec![])
        .with_image_readers(vec![
            StaticImageReader::err(
                "wl-paste",
                "clipboard image exceeds 10 MiB limit (10485761 bytes)",
            ),
            StaticImageReader::ok_none("xclip"),
        ]);
    let err = size_limit_propagates.read_image().unwrap_err();
    assert!(err.contains("10 MiB"), "unexpected error: {err}");

    let all_unavailable =
        ChainedClipboardDriver::new(vec![], vec![], vec![]).with_image_readers(vec![
            StaticImageReader::err("wl-paste", "wl-paste: missing"),
            StaticImageReader::err("xclip", "xclip: missing"),
        ]);
    assert_eq!(
        all_unavailable.read_image(),
        Err("wl-paste: missing; xclip: missing".to_string())
    );
}
