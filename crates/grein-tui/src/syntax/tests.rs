use super::*;

struct CustomTagHighlighter;

impl CodeSyntaxHighlighter for CustomTagHighlighter {
    fn supports_language(&self, lang_tag: &str) -> bool {
        lang_tag == "custom"
    }

    fn highlight_line_with_comment_color(
        &self,
        _lang: Lang,
        line: &str,
        _in_block_comment: &mut bool,
        comment_color: Color,
    ) -> Line<'static> {
        Line::from(Span::styled(
            format!("custom:{line}"),
            Style::default().fg(comment_color),
        ))
    }

    fn highlight_block(
        &self,
        lang_tag: &str,
        code: &str,
        comment_color: Color,
    ) -> Vec<Line<'static>> {
        code.lines()
            .map(|l| {
                Line::from(Span::styled(
                    format!("{lang_tag}:{l}"),
                    Style::default().fg(comment_color),
                ))
            })
            .collect()
    }
}

#[test]
fn test_code_syntax_highlighter_isp_contract_and_two_face_languages() {
    let custom: &dyn CodeSyntaxHighlighter = &CustomTagHighlighter;
    assert!(custom.supports_language("custom"));
    let custom_lines = custom.highlight_block("custom", "a\nb", Color::Cyan);
    assert_eq!(custom_lines.len(), 2);
    assert_eq!(custom_lines[0].spans[0].content, "custom:a");
    assert_eq!(custom_lines[0].spans[0].style.fg, Some(Color::Cyan));

    let hl: &dyn CodeSyntaxHighlighter = default_highlighter();
    for tag in [
        "rust", "nix", "ts", "tsx", "toml", "bash", "json", "yaml", "diff",
    ] {
        assert!(hl.supports_language(tag), "expected support for {tag}");
    }
    for plain in ["", "text", "markdown"] {
        assert!(!hl.supports_language(plain), "expected plain for {plain:?}");
    }

    let nix = hl.highlight_block(
        "nix",
        "{ pkgs ? import <nixpkgs> {} }:\nlet x = \"ok\"; in with pkgs; [ hello ]",
        Color::DarkGray,
    );
    assert_eq!(nix.len(), 2);
    assert!(nix[1]
        .spans
        .iter()
        .any(|s| s.content == "let" && s.style.fg == Some(Color::Magenta)));
    assert!(nix[1]
        .spans
        .iter()
        .any(|s| s.content == "with" && s.style.fg == Some(Color::Magenta)));
    assert!(nix[1]
        .spans
        .iter()
        .any(|s| s.content == "\"ok\"" && s.style.fg == Some(Color::Green)));

    let latte = ThemePalette::from_preset(crate::theme::ThemePreset::CatppuccinLatte);
    let latte_syn = SyntaxPalette::from_theme(&latte);
    let themed_nix =
        hl.highlight_block_with_palette("nix", "let x = \"ok\"; in x # note", &latte_syn);
    assert!(themed_nix[0]
        .spans
        .iter()
        .any(|s| s.content == "let" && s.style.fg == Some(latte_syn.keyword)));
    assert!(themed_nix[0]
        .spans
        .iter()
        .any(|s| s.content == "\"ok\"" && s.style.fg == Some(latte_syn.string)));
    assert!(themed_nix[0]
        .spans
        .iter()
        .any(|s| s.content == "# note" && s.style.fg == Some(latte_syn.comment)));

    let themed_diff = hl.highlight_block_with_palette(
        "diff",
        "--- a/f\n@@ -1 +1 @@\n-old\n+new\n ctx",
        &latte_syn,
    );
    assert_eq!(themed_diff[0].spans[0].style.fg, Some(latte_syn.diff_meta));
    assert_eq!(themed_diff[1].spans[0].style.fg, Some(latte_syn.diff_hunk));
    assert_eq!(
        themed_diff[2].spans[0].style.fg,
        Some(latte_syn.diff_remove)
    );
    assert_eq!(themed_diff[3].spans[0].style.fg, Some(latte_syn.diff_add));
}

#[test]
fn test_info_string_normalization_and_aliases() {
    let hl = default_highlighter();
    for tag in [
        "dockerfile",
        "docker",
        "makefile",
        "make",
        "mk",
        "gnumake",
        "tf",
        "hcl",
        "terraform",
        "csharp",
        "cs",
        "c#",
        "fsharp",
        "fs",
        "f#",
        "kotlin",
        "kt",
        "kts",
        "ruby",
        "rb",
        "elixir",
        "ex",
        "exs",
        "powershell",
        "ps1",
        "pwsh",
        "graphql",
        "gql",
        "proto",
        "protobuf",
        "svelte",
        "vue",
        "shellscript",
        "fish",
        "ksh",
        "objective-c",
        "objc",
        "json5",
        "jsonl",
        "haskell",
        "hs",
        "ocaml",
        "ml",
        "clojure",
        "clj",
        "erlang",
        "erl",
        "perl",
        "pl",
        "latex",
        "tex",
        "ini",
        "cfg",
        "conf",
        "gradle",
        "cmake",
        "java",
        "zig",
        "swift",
        "php",
        "lua",
        "html",
        "css",
        "rust,no_run",
        "ts:src/app.ts",
        "python{linenos=true}",
        "yaml;title=cfg",
        ".rs",
        ".py",
    ] {
        assert!(hl.supports_language(tag), "expected support for {tag}");
    }

    for plain in [
        "",
        "   ",
        "text",
        "txt",
        "plain",
        "markdown",
        "md",
        "text,no_run",
    ] {
        assert!(!hl.supports_language(plain), "expected plain for {plain:?}");
    }

    assert_eq!(Lang::from_fence_tag("rust,no_run"), Lang::Rust);
    assert_eq!(Lang::from_fence_tag("ts:src/app.ts"), Lang::JsTs);
    assert_eq!(Lang::from_fence_tag("python{linenos=true}"), Lang::Python);
    assert_eq!(Lang::from_fence_tag(".rs"), Lang::Rust);
}

#[test]
fn test_richer_scopes_functions_operators_and_storage_keywords() {
    let tokyo = ThemePalette::from_preset(crate::theme::ThemePreset::TokyoNight);
    let syn = SyntaxPalette::from_theme(&tokyo);
    let hl = default_highlighter();

    let py = hl.highlight_block_with_palette(
        "python",
        "def check(a, b):\n    return a and b or not (a in b)",
        &syn,
    );
    let check_span = py[0]
        .spans
        .iter()
        .find(|s| s.content == "check")
        .expect("check fn");
    assert_eq!(check_span.style.fg, Some(syn.function));
    for word_op in ["and", "or", "not", "in"] {
        let sp = py[1]
            .spans
            .iter()
            .find(|s| s.content.trim() == word_op)
            .unwrap_or_else(|| panic!("missing word op {word_op} in {:?}", py[1].spans));
        assert_eq!(sp.style.fg, Some(syn.keyword), "word op {word_op}");
    }
    assert!(
        py[0]
            .spans
            .iter()
            .filter(|s| s.content.contains('(') || s.content.contains(')'))
            .all(|s| s.style.fg != Some(syn.function)),
        "punctuation must not use function color"
    );

    let kt = hl.highlight_block_with_palette(
        "kotlin",
        "package demo\nfun greet() { val x = 1 + 2 }",
        &syn,
    );
    assert!(kt[0]
        .spans
        .iter()
        .any(|s| s.content == "package" && s.style.fg == Some(syn.keyword)));
    assert!(kt[1]
        .spans
        .iter()
        .any(|s| s.content == "fun" && s.style.fg == Some(syn.keyword)));
    assert!(kt[1]
        .spans
        .iter()
        .any(|s| s.content == "val" && s.style.fg == Some(syn.keyword)));

    let rust = hl.highlight_block_with_palette(
        "rust",
        "fn add(a: i32, b: i32) -> i32 { let mut c = a + b; if c == 0 && a != b { c } else { 1 } }",
        &syn,
    );
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "add" && s.style.fg == Some(syn.function)));
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "+" && s.style.fg == Some(syn.operator)));
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "==" && s.style.fg == Some(syn.operator)));
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "&&" && s.style.fg == Some(syn.operator)));
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "!=" && s.style.fg == Some(syn.operator)));
    assert!(rust[0]
        .spans
        .iter()
        .any(|s| s.content == "mut" && s.style.fg == Some(syn.keyword)));
}

#[test]
fn test_block_lru_cache_hits_evicts_and_skips_oversized() {
    use std::sync::Arc;

    let tokyo = ThemePalette::from_preset(crate::theme::ThemePreset::TokyoNight);
    let syn = SyntaxPalette::from_theme(&tokyo);
    let hl = default_highlighter();

    let code = "let cached_probe = 123;";
    let first = hl.highlight_block_with_palette("rust", code, &syn);
    let second = hl.highlight_block_with_palette("rust,no_run", code, &syn);
    assert_eq!(first, second);

    // Oversized block (> 32 KiB) bypasses cache cleanly and still renders accurately.
    let big_line = "let x = 1;\n";
    let big_code = big_line.repeat((33 * 1024) / big_line.len() + 1);
    assert!(big_code.len() > 32 * 1024);
    let big_rendered = hl.highlight_block_with_palette("rust", &big_code, &syn);
    assert_eq!(big_rendered.len(), big_code.lines().count());

    // Verify LRU capacity and eviction on an isolated local cache
    // so concurrent tests populating the global BLOCK_CACHE cannot cause flakes.
    let key_base = |i: usize| syntect_adapter::HighlightCacheKey {
        lang_cache_key: "rust".into(),
        code: format!("let k_{i} = {i};"),
        palette: syn,
    };
    {
        let cap = syntect_adapter::BLOCK_CACHE_CAPACITY;
        let mut local_cache = lru::LruCache::new(
            std::num::NonZeroUsize::new(cap).unwrap_or(std::num::NonZeroUsize::MIN),
        );
        for i in 0..(cap + 2) {
            local_cache.put(key_base(i), Arc::new(Vec::<Vec<(String, Style)>>::new()));
        }
        assert_eq!(local_cache.len(), cap);
        assert!(local_cache.get(&key_base(0)).is_none());
        assert!(local_cache.get(&key_base(1)).is_none());
        assert!(local_cache.get(&key_base(cap + 1)).is_some());
    }
    // Verify streaming fence highlighting stays isolated in STREAMING_FENCE_CACHE
    // without inserting streaming keys into BLOCK_CACHE.
    let unique_stream_tag = "ws7_isolated_stream_probe_999";
    for i in 0..20 {
        let streaming = format!("fn {unique_stream_tag}_{i}() {{\n    let v = {i};\n");
        let _ = hl.highlight_streaming_block_with_palette("rust", &streaming, &syn);
    }
    {
        let cache = syntect_adapter::block_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(
            cache
                .iter()
                .all(|(k, _)| !k.code.contains(unique_stream_tag)),
            "streaming fence highlighting must not pollute BLOCK_CACHE"
        );
    }
    {
        let cache = syntect_adapter::streaming_fence_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(cache.len() <= 8);
    }
}

#[test]
fn test_streaming_fence_matches_full_highlight_token_by_token() {
    let tokyo = ThemePalette::from_preset(crate::theme::ThemePreset::TokyoNight);
    let syn = SyntaxPalette::from_theme(&tokyo);
    let hl = default_highlighter();

    let rust_sample = "/* multi-line\n * block comment\n */\npub fn greet(name: &str) -> String {\n    let s = \"hello\nworld\";\n    let n = 42;\n    format!(\"{s}: {name} {n}\")\n}\n";
    let python_sample = "\"\"\"module\ndocstring\n\"\"\"\ndef compute(a, b):\n    # trailing comment\n    return a and b or not (a in [1, 2, 3])\n";

    for (lang, sample) in [("rust", rust_sample), ("python", python_sample)] {
        let mut acc = String::new();
        for ch in sample.chars() {
            acc.push(ch);
            let streaming = hl.highlight_streaming_block_with_palette(lang, &acc, &syn);
            let full = hl.highlight_block_with_palette(lang, &acc, &syn);
            assert_eq!(
                streaming,
                full,
                "streaming mismatch for {lang} at prefix len {}: {acc:?}",
                acc.len()
            );
        }
    }

    let crlf = "fn main() {\r\n    let x = 1;\r\n    /* c\r\n    d */\r\n    let y = x + 2;";
    let mut crlf_acc = String::new();
    for ch in crlf.chars() {
        crlf_acc.push(ch);
        assert_eq!(
            hl.highlight_streaming_block_with_palette("rust", &crlf_acc, &syn),
            hl.highlight_block_with_palette("rust", &crlf_acc, &syn),
            "CRLF streaming mismatch at len {}",
            crlf_acc.len()
        );
    }
}

#[test]
fn test_default_palette_and_22_language_highlighting() {
    let def = SyntaxPalette::default();
    assert_eq!(def.keyword, Color::Magenta);
    assert_eq!(def.function, Color::Blue);
    assert_eq!(def.type_name, Color::Cyan);
    assert_eq!(def.string, Color::Green);
    assert_eq!(def.number, Color::LightYellow);
    assert_eq!(def.comment, Color::DarkGray);
    assert_eq!(def.attribute, Color::LightBlue);
    assert_eq!(def.operator, Color::Gray);

    let tokyo = ThemePalette::from_preset(crate::theme::ThemePreset::TokyoNight);
    let syn = SyntaxPalette::from_theme(&tokyo);
    let hl = default_highlighter();

    let samples: &[(&str, &str)] = &[
        ("java", "package app;\npublic class Main { int x = 1; }"),
        ("kotlin", "package app\nfun main() { val s = \"ok\" }"),
        ("ruby", "module App\n  def run; puts \"hi\"; end\nend"),
        ("html", "<section id=\"main\">ok</section>"),
        ("css", "body { color: #112233; margin: 4px; }"),
        ("dockerfile", "FROM rust:1.80\nRUN cargo build --release"),
        (
            "hcl",
            "resource \"aws_s3_bucket\" \"b\" {\n  acl = \"private\"\n}",
        ),
        (
            "zig",
            "const std = @import(\"std\");\npub fn main() void {}",
        ),
        ("swift", "protocol Named { var name: String { get } }"),
        ("csharp", "namespace App;\npublic record Item(int Id);"),
        ("php", "<?php\nfunction greet($n) { return \"hi\"; }"),
        ("lua", "local function add(a, b) return a + b end"),
        ("go", "package main\nfunc main() { x := 1 }"),
        ("python", "def greet(name: str) -> str:\n    return \"hi\""),
        ("rust", "pub fn f() -> usize { 42 }"),
        ("ts", "export const n: number = 1 + 2;"),
        ("sql", "SELECT id FROM users WHERE active = true;"),
        (
            "bash",
            "export FOO=\"bar\"\nif [ -n \"$FOO\" ]; then echo 1; fi",
        ),
        ("yaml", "name: grein\nenabled: true\nport: 8080"),
        ("toml", "[package]\nname = \"grein\"\nport = 8080"),
        ("json", "{\"name\": \"grein\", \"count\": 3}"),
        ("diff", "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b"),
    ];

    for &(lang, code) in samples {
        let lines = hl.highlight_block_with_palette(lang, code, &syn);
        assert!(!lines.is_empty(), "empty lines for {lang}");
        let has_styled = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .any(|s| s.style.fg.is_some() && s.style.fg != Some(Color::Reset));
        assert!(
            has_styled,
            "expected highlighted spans for {lang}: {lines:?}"
        );
    }
}

#[test]
fn test_pass1_fixes_attribute_distinctness_imports_arrows_escapes_and_empty_lines() {
    use crate::theme::ThemePreset;

    for &preset in ThemePreset::all() {
        let mut theme = ThemePalette::from_preset(preset);
        let syn = SyntaxPalette::from_theme(&theme);
        if preset == ThemePreset::Ansi {
            theme.text = Color::White;
            let partial_override = SyntaxPalette::from_theme(&theme);
            assert_eq!(partial_override.function, Color::Blue);
            assert_eq!(partial_override.attribute, Color::LightBlue);
        } else {
            assert_ne!(syn.attribute, syn.type_name, "{preset:?}");
            assert_ne!(syn.attribute, syn.number, "{preset:?}");
            assert_ne!(syn.attribute, syn.function, "{preset:?}");
            assert_ne!(syn.attribute, syn.keyword, "{preset:?}");
        }
    }

    let mut custom = ThemePalette::from_preset(ThemePreset::Ansi);
    custom.panel_bg = Color::Indexed(0);
    custom.bg = Color::Indexed(0);
    custom.diff_hunk = Color::Indexed(0);
    custom.error = Color::Reset;
    custom.user_accent = Color::Green;
    let custom_syn = SyntaxPalette::from_theme(&custom);
    assert_ne!(custom_syn.attribute, Color::Indexed(0));
    assert_ne!(custom_syn.attribute, Color::Reset);

    let tokyo = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let syn = SyntaxPalette::from_theme(&tokyo);
    let hl = default_highlighter();

    let py = hl.highlight_block_with_palette("python", "from sys import argv", &syn);
    assert!(
        py[0]
            .spans
            .iter()
            .any(|s| s.content == "import" && s.style.fg == Some(syn.keyword)),
        "expected Python import as keyword: {:?}",
        py[0].spans
    );

    let c_code = hl.highlight_block_with_palette(
        "c",
        "#include <stdio.h>\n#define X 1 \\\n\nint y = 2;",
        &syn,
    );
    assert!(
        c_code[0]
            .spans
            .iter()
            .any(|s| s.content.contains("include") && s.style.fg == Some(syn.attribute)),
        "expected C #include as attribute: {:?}",
        c_code[0].spans
    );
    assert!(
        c_code[3]
            .spans
            .iter()
            .any(|s| s.content == "2" && s.style.fg == Some(syn.number)),
        "expected empty line after macro continuation to advance parser state cleanly: {:?}",
        c_code[3].spans
    );

    let js = hl.highlight_block_with_palette("js", "const f = (x) => x;", &syn);
    assert!(
        js[0]
            .spans
            .iter()
            .any(|s| s.content == "=>" && s.style.fg == Some(syn.operator)),
        "expected JS arrow => as operator: {:?}",
        js[0].spans
    );

    let rs_escaped = hl.highlight_block_with_palette(
        "rust",
        "let q = '\\''; let hx = '\\x7f'; let uc = '\\u{41}'; let unclosed = '\\z + &'a;",
        &syn,
    );
    assert!(
        rs_escaped[0]
            .spans
            .iter()
            .any(|s| s.content == "'\\''" && s.style.fg == Some(syn.string)),
        "expected escaped single-quote char literal highlighted: {:?}",
        rs_escaped[0].spans
    );
    assert!(
        rs_escaped[0]
            .spans
            .iter()
            .any(|s| s.content.contains("\\x7f") && s.style.fg == Some(syn.string)),
        "expected hex escape char literal highlighted: {:?}",
        rs_escaped[0].spans
    );
    assert!(
        rs_escaped[0]
            .spans
            .iter()
            .any(|s| s.content.contains("\\u{41}") && s.style.fg == Some(syn.string)),
        "expected unicode escape char literal highlighted: {:?}",
        rs_escaped[0].spans
    );
    assert!(
        !rs_escaped[0]
            .spans
            .iter()
            .any(|s| s.style.fg == Some(syn.string) && s.content.contains("'a")),
        "invalid backslash escape must not scan unboundedly into later lifetime: {:?}",
        rs_escaped[0].spans
    );
}
