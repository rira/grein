use super::*;

struct StaticWriter {
    name: &'static str,
    result: Result<(), String>,
    recorded: Arc<Mutex<Vec<String>>>,
    fallback: bool,
}

impl StaticWriter {
    fn ok(
        name: &'static str,
        recorded: Arc<Mutex<Vec<String>>>,
    ) -> Arc<dyn ClipboardWriterBackend> {
        Arc::new(Self {
            name,
            result: Ok(()),
            recorded,
            fallback: false,
        })
    }

    fn err(
        name: &'static str,
        msg: &str,
        recorded: Arc<Mutex<Vec<String>>>,
    ) -> Arc<dyn ClipboardWriterBackend> {
        Arc::new(Self {
            name,
            result: Err(format!("{name}: {msg}")),
            recorded,
            fallback: false,
        })
    }
}

impl ClipboardWriterBackend for StaticWriter {
    fn name(&self) -> &str {
        self.name
    }

    fn write(&self, text: &str) -> Result<(), String> {
        if let Ok(mut guard) = self.recorded.lock() {
            guard.push(format!("{}:{text}", self.name));
        }
        self.result.clone()
    }

    fn is_fallback(&self) -> bool {
        self.fallback
    }
}

struct StaticReader {
    name: &'static str,
    result: Result<String, String>,
}

impl StaticReader {
    fn ok(name: &'static str, text: &str) -> Arc<dyn ClipboardReaderBackend> {
        Arc::new(Self {
            name,
            result: Ok(text.to_string()),
        })
    }

    fn err(name: &'static str, msg: &str) -> Arc<dyn ClipboardReaderBackend> {
        Arc::new(Self {
            name,
            result: Err(format!("{name}: {msg}")),
        })
    }
}

impl ClipboardReaderBackend for StaticReader {
    fn name(&self) -> &str {
        self.name
    }

    fn read(&self) -> Result<String, String> {
        self.result.clone()
    }
}

#[test]
fn test_base64_rfc4648_vectors() {
    assert_eq!(encode_base64(b""), "");
    assert_eq!(encode_base64(b"f"), "Zg==");
    assert_eq!(encode_base64(b"fo"), "Zm8=");
    assert_eq!(encode_base64(b"foo"), "Zm9v");
    assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
    assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
    assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
}

#[test]
fn test_write_osc52_to_writer() {
    let mut buf = Vec::new();
    write_osc52_seq(&mut buf, &encode_osc52("abc", false)).unwrap();
    assert_eq!(buf, b"\x1b]52;c;YWJj\x07");

    buf.clear();
    write_osc52_seq(&mut buf, &encode_osc52("abc", true)).unwrap();
    assert_eq!(buf, b"\x1bPtmux;\x1b\x1b]52;c;YWJj\x07\x1b\\");
}

#[test]
fn test_for_platform_registers_expected_backend_chains() {
    let mac = ChainedClipboardDriver::for_platform(true, false);
    assert_eq!(mac.writer_names(), vec!["osc52", "pbcopy"]);
    assert_eq!(mac.clipboard_reader_names(), vec!["pbpaste"]);
    assert_eq!(mac.primary_reader_names(), vec!["pbpaste"]);

    let wayland = ChainedClipboardDriver::for_platform(false, true);
    assert_eq!(
        wayland.writer_names(),
        vec!["osc52", "wl-copy", "xclip", "xsel"]
    );
    assert_eq!(
        wayland.clipboard_reader_names(),
        vec!["wl-paste", "xclip", "xsel"]
    );
    assert_eq!(
        wayland.primary_reader_names(),
        vec!["wl-paste", "xclip", "xsel"]
    );

    let x11 = ChainedClipboardDriver::for_platform(false, false);
    assert_eq!(x11.writer_names(), vec!["osc52", "xclip", "xsel"]);
    assert_eq!(x11.clipboard_reader_names(), vec!["xclip", "xsel"]);
    assert_eq!(x11.primary_reader_names(), vec!["xclip", "xsel"]);
}

#[test]
fn test_chained_driver_copy_prefers_native_over_osc52_and_falls_back_cleanly() {
    let sink = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let driver = ChainedClipboardDriver::new(
        vec![
            Arc::new(Osc52Backend::with_sink(false, Arc::clone(&sink)))
                as Arc<dyn ClipboardWriterBackend>,
            StaticWriter::err("wl-copy", "missing", Arc::clone(&recorded)),
            StaticWriter::ok("xclip", Arc::clone(&recorded)),
            StaticWriter::ok("xsel", Arc::clone(&recorded)),
        ],
        vec![],
        vec![],
    );

    assert_eq!(driver.copy("hello"), Ok("xclip".to_string()));
    assert_eq!(*sink.lock().unwrap(), b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(
        *recorded.lock().unwrap(),
        vec!["wl-copy:hello".to_string(), "xclip:hello".to_string()]
    );

    let osc_sink = Arc::new(Mutex::new(Vec::new()));
    let osc_only_fallback = ChainedClipboardDriver::new(
        vec![
            Arc::new(Osc52Backend::with_sink(true, Arc::clone(&osc_sink)))
                as Arc<dyn ClipboardWriterBackend>,
            StaticWriter::err("wl-copy", "missing", Arc::new(Mutex::new(Vec::new()))),
        ],
        vec![],
        vec![],
    );
    assert_eq!(osc_only_fallback.copy("abc"), Ok("osc52".to_string()));
    assert_eq!(
        *osc_sink.lock().unwrap(),
        b"\x1bPtmux;\x1b\x1b]52;c;YWJj\x07\x1b\\"
    );

    let empty = ChainedClipboardDriver::new(vec![], vec![], vec![]);
    assert_eq!(
        empty.copy("x"),
        Err("no clipboard backend available".to_string())
    );
    assert_eq!(
        empty.read_clipboard(),
        Err("no clipboard backend available".to_string())
    );
    assert_eq!(
        empty.read_primary(),
        Err("no clipboard backend available".to_string())
    );
}

#[test]
fn test_chained_driver_injected_readers_fallback_and_error_aggregation() {
    let driver = ChainedClipboardDriver::new(
        vec![
            StaticWriter::err("wl-copy", "absent", Arc::new(Mutex::new(Vec::new()))),
            StaticWriter::err("xclip", "absent", Arc::new(Mutex::new(Vec::new()))),
        ],
        vec![
            StaticReader::err("wl-paste", "absent"),
            StaticReader::ok("xclip", "clip-text"),
        ],
        vec![
            StaticReader::err("wl-paste", "absent"),
            StaticReader::err("xclip", "empty"),
        ],
    );

    assert_eq!(
        driver.copy("payload"),
        Err("wl-copy: absent; xclip: absent".to_string())
    );
    assert_eq!(driver.read_clipboard(), Ok("clip-text".to_string()));
    assert_eq!(
        driver.read_primary(),
        Err("wl-paste: absent; xclip: empty".to_string())
    );
}

#[test]
fn test_wslg_empty_wl_paste_falls_back_to_powershell_and_uses_utf8_encoding() {
    let driver = ChainedClipboardDriver::new(
        vec![],
        vec![
            StaticReader::ok("wl-paste", ""),
            StaticReader::ok("powershell.exe", "windows clipboard 🦀"),
        ],
        vec![],
    );
    assert_eq!(
        driver.read_clipboard(),
        Ok("windows clipboard 🦀".to_string())
    );

    let non_wsl = ChainedClipboardDriver::new(
        vec![],
        vec![
            StaticReader::ok("wl-paste", ""),
            StaticReader::ok("xclip", "stale xclip"),
        ],
        vec![],
    );
    assert_eq!(non_wsl.read_clipboard(), Ok(String::new()));

    let wsl_driver = ChainedClipboardDriver::for_platform_with_wsl(false, true, true);
    assert_eq!(
        wsl_driver.clipboard_reader_names(),
        vec!["wl-paste", "xclip", "xsel", "powershell.exe"]
    );

    assert_eq!(
        encode_utf16le_with_bom("A🦀"),
        vec![0xFF, 0xFE, b'A', 0x00, 0x3E, 0xD8, 0x80, 0xDD]
    );
    assert!(is_clip_exe("clip.exe"));
    assert!(is_clip_exe(WSL_CLIP_FALLBACK));
}

#[test]
fn test_osc52_backend_respects_osc52_clipboard_false_capability() {
    use crate::terminal::providers::{AppleTerminalProvider, GhosttyProvider};

    let apple_sink = Arc::new(Mutex::new(Vec::new()));
    let apple_osc = Osc52Backend::with_adapter_and_sink(
        Arc::new(AppleTerminalProvider),
        Arc::clone(&apple_sink),
    );
    let err = apple_osc
        .write("secret")
        .expect_err("AppleTerminalProvider must disable OSC 52");
    assert!(err.contains("unsupported"), "{err}");
    assert!(apple_sink.lock().unwrap().is_empty());

    let driver = ChainedClipboardDriver::new(
        vec![
            Arc::new(apple_osc) as Arc<dyn ClipboardWriterBackend>,
            StaticWriter::ok("pbcopy", Arc::new(Mutex::new(Vec::new()))),
        ],
        vec![],
        vec![],
    );
    assert!(!driver.copy_osc52_only("secret"));
    assert_eq!(driver.copy("secret"), Ok("pbcopy".to_string()));
    assert!(apple_sink.lock().unwrap().is_empty());

    let ghostty_sink = Arc::new(Mutex::new(Vec::new()));
    let ghostty_driver = ChainedClipboardDriver::new(
        vec![Arc::new(Osc52Backend::with_adapter_and_sink(
            Arc::new(GhosttyProvider),
            Arc::clone(&ghostty_sink),
        )) as Arc<dyn ClipboardWriterBackend>],
        vec![],
        vec![],
    );
    assert!(ghostty_driver.copy_osc52_only("ok"));
    assert_eq!(*ghostty_sink.lock().unwrap(), b"\x1b]52;c;b2s=\x07");
}
