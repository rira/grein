use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_allowlisted(rel: &str, allowlist: &[&str]) -> bool {
    allowlist.iter().any(|entry| {
        if entry.ends_with('/') {
            rel.starts_with(entry)
        } else {
            rel == *entry
        }
    })
}

fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    out.sort();
}

fn all_crate_src_files(root: &Path) -> Vec<PathBuf> {
    let crates_dir = root.join("crates");
    assert!(crates_dir.is_dir(), "missing crates directory");
    let mut files = Vec::new();
    for entry in fs::read_dir(&crates_dir).expect("read crates dir") {
        let src_dir = entry.expect("crate entry").path().join("src");
        if src_dir.is_dir() {
            collect_rs_files(&src_dir, &mut files);
        }
    }
    files.sort();
    assert!(!files.is_empty(), "expected .rs files under crates/*/src");
    files
}

fn is_dedicated_test_submodule(path: &Path) -> bool {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if file_name == "tests.rs"
        || file_name == "test_bind.rs"
        || file_name.starts_with("tests_")
        || file_name.ends_with("_tests.rs")
        || file_name.ends_with("_schema_test.rs")
    {
        return true;
    }
    path.components()
        .any(|c| c.as_os_str().to_str() == Some("tests"))
}

fn has_mod_decl(tokens: &[Token], expected_mod_name: &str) -> bool {
    tokens.windows(3).any(|w| {
        matches!(&w[0].kind, TokenKind::Ident(id) if id == "mod")
            && matches!(&w[1].kind, TokenKind::Ident(id) if id == expected_mod_name)
            && matches!(w[2].kind, TokenKind::Punct(';'))
    })
}

fn has_cfg_test_mod_decl(tokens: &[Token], expected_mod_name: &str) -> bool {
    let mut i = 0usize;
    while i < tokens.len() {
        if let Some(after_cfg) = match_cfg_test_attr(tokens, i) {
            let mut probe = after_cfg;
            while let Some(next_attr) = skip_attribute(tokens, probe) {
                probe = next_attr;
            }
            let mod_idx = skip_optional_visibility(tokens, probe);
            if matches!(tokens.get(mod_idx), Some(Token { kind: TokenKind::Ident(id), .. }) if id == "mod")
                && matches!(tokens.get(mod_idx + 1), Some(Token { kind: TokenKind::Ident(id), .. }) if id == expected_mod_name)
                && matches!(
                    tokens.get(mod_idx + 2),
                    Some(Token {
                        kind: TokenKind::Punct(';'),
                        ..
                    })
                )
            {
                return true;
            }
            i = after_cfg;
            continue;
        }
        i += 1;
    }
    false
}

fn attr_matches_path(tokens: &[Token], attr_start: usize, file_name: &str) -> bool {
    let is_punct = |pos: usize, ch: char| {
        matches!(
            tokens.get(pos),
            Some(Token {
                kind: TokenKind::Punct(c),
                ..
            }) if *c == ch
        )
    };
    let is_ident = |pos: usize, s: &str| {
        matches!(
            tokens.get(pos),
            Some(Token {
                kind: TokenKind::Ident(id),
                ..
            }) if id == s
        )
    };
    let is_string = |pos: usize, s: &str| {
        matches!(
            tokens.get(pos),
            Some(Token {
                kind: TokenKind::StringLit(val),
                ..
            }) if val == s
        )
    };

    is_punct(attr_start, '#')
        && is_punct(attr_start + 1, '[')
        && is_ident(attr_start + 2, "path")
        && is_punct(attr_start + 3, '=')
        && is_string(attr_start + 4, file_name)
        && is_punct(attr_start + 5, ']')
}

fn skip_optional_visibility(tokens: &[Token], mut idx: usize) -> usize {
    if matches!(
        tokens.get(idx),
        Some(Token {
            kind: TokenKind::Ident(id),
            ..
        }) if id == "pub"
    ) {
        idx += 1;
        if matches!(
            tokens.get(idx),
            Some(Token {
                kind: TokenKind::Punct('('),
                ..
            })
        ) {
            idx = skip_balanced_bracket_group(tokens, idx, '(', ')');
        }
    }
    idx
}

fn has_cfg_test_path_mod_decl(tokens: &[Token], file_name: &str) -> bool {
    let mut i = 0usize;
    while i < tokens.len() {
        let Some(first_end) = skip_attribute(tokens, i) else {
            i += 1;
            continue;
        };
        let mut saw_cfg_test = match_cfg_test_attr(tokens, i).is_some();
        let mut saw_path = attr_matches_path(tokens, i, file_name);
        let mut probe = first_end;
        while let Some(next_end) = skip_attribute(tokens, probe) {
            if match_cfg_test_attr(tokens, probe).is_some() {
                saw_cfg_test = true;
            }
            if attr_matches_path(tokens, probe, file_name) {
                saw_path = true;
            }
            probe = next_end;
        }
        if saw_cfg_test && saw_path {
            let mod_idx = skip_optional_visibility(tokens, probe);
            if matches!(
                tokens.get(mod_idx),
                Some(Token {
                    kind: TokenKind::Ident(id),
                    ..
                }) if id == "mod"
            ) && matches!(
                tokens.get(mod_idx + 1),
                Some(Token {
                    kind: TokenKind::Ident(_),
                    ..
                })
            ) && matches!(
                tokens.get(mod_idx + 2),
                Some(Token {
                    kind: TokenKind::Punct(';'),
                    ..
                })
            ) {
                return true;
            }
        }
        i = probe;
    }
    false
}

fn verify_dedicated_test_file_is_cfg_test_gated(path: &Path) {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let stem = path.file_stem().and_then(|n| n.to_str()).unwrap_or("");
    let parent = path.parent().expect("test file parent");

    let (mod_file, expected_mod_name) = if path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("tests")
    {
        if file_name == "mod.rs" {
            let grand = parent.parent().expect("tests parent");
            let candidate_mod = grand.join("mod.rs");
            let candidate_lib = grand.join("lib.rs");
            let owner = if candidate_mod.is_file() {
                candidate_mod
            } else {
                candidate_lib
            };
            (owner, "tests".to_string())
        } else {
            let tests_mod = parent.join("mod.rs");
            assert!(
                tests_mod.is_file(),
                "missing tests/mod.rs for {}",
                path.display()
            );
            let grand = parent.parent().expect("tests parent");
            let owner = if grand.join("mod.rs").is_file() {
                grand.join("mod.rs")
            } else {
                grand.join("lib.rs")
            };
            let tests_mod_src = fs::read_to_string(&tests_mod).expect("read tests/mod.rs");
            let tests_mod_tokens = tokenize_rust_code(&tests_mod_src);
            assert!(
                has_mod_decl(&tests_mod_tokens, stem),
                "expected `mod {stem};` in {}",
                tests_mod.display()
            );
            (owner, "tests".to_string())
        }
    } else {
        let candidate_mod = parent.join("mod.rs");
        let candidate_lib = parent.join("lib.rs");
        let owner = if candidate_mod.is_file() {
            candidate_mod
        } else {
            candidate_lib
        };
        (owner, stem.to_string())
    };

    let mut candidate_owners = vec![mod_file.clone()];
    if let Some(sub) = stem.strip_prefix("tests_") {
        let sibling = parent.join(format!("{sub}.rs"));
        if sibling.is_file() {
            candidate_owners.push(sibling);
        }
    }
    if let Some(sub) = stem.strip_suffix("_tests") {
        let sibling = parent.join(format!("{sub}.rs"));
        if sibling.is_file() {
            candidate_owners.push(sibling);
        }
    }
    let mut found_gated = candidate_owners.iter().any(|owner| {
        if !owner.is_file() {
            return false;
        }
        let owner_src =
            fs::read_to_string(owner).unwrap_or_else(|e| panic!("read {}: {e}", owner.display()));
        let owner_tokens = tokenize_rust_code(&owner_src);
        has_cfg_test_mod_decl(&owner_tokens, &expected_mod_name)
            || has_cfg_test_path_mod_decl(&owner_tokens, file_name)
    });
    if !found_gated {
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let sibling = entry.path();
                if sibling == path
                    || !sibling.is_file()
                    || sibling.extension().and_then(|e| e.to_str()) != Some("rs")
                    || candidate_owners.contains(&sibling)
                {
                    continue;
                }
                let owner_src = fs::read_to_string(&sibling)
                    .unwrap_or_else(|e| panic!("read {}: {e}", sibling.display()));
                let owner_tokens = tokenize_rust_code(&owner_src);
                if has_cfg_test_path_mod_decl(&owner_tokens, file_name) {
                    found_gated = true;
                    break;
                }
            }
        }
    }
    assert!(
        found_gated,
        "dedicated test file {} must be gated by #[cfg(test)] `mod {expected_mod_name};` in {}",
        path.display(),
        mod_file.display()
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Punct(char),
    StringLit(String),
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn try_raw_string_span(bytes: &[u8], start: usize) -> Option<(usize, usize, usize, usize)> {
    let mut i = start;
    if bytes.get(i) == Some(&b'b') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let content_start = i;
    let mut newlines = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            newlines += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some((content_start, i, i + 1 + hashes, newlines));
            }
        }
        i += 1;
    }
    Some((content_start, bytes.len(), bytes.len(), newlines))
}

fn try_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let next = *bytes.get(start + 1)?;
    if next == b'\n' || next == b'\r' {
        return None;
    }
    if next == b'\\' {
        let esc = *bytes.get(start + 2)?;
        if esc == b'\n' || esc == b'\r' {
            return None;
        }
        if matches!(esc, b'\'' | b'\\' | b'"' | b'n' | b'r' | b't' | b'0') {
            return (bytes.get(start + 3) == Some(&b'\'')).then_some(start + 4);
        }
        let mut i = start + 3;
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            i += 1;
        }
        None
    } else if bytes.get(start + 2) == Some(&b'\'') {
        Some(start + 3)
    } else {
        // Multi-byte UTF-8 char literal (e.g. '─') on same line without spaces
        let rest = std::str::from_utf8(&bytes[start + 1..]).ok()?;
        let ch = rest.chars().next()?;
        let after = start + 1 + ch.len_utf8();
        if bytes.get(after) == Some(&b'\'') {
            Some(after + 1)
        } else {
            None
        }
    }
}

fn tokenize_rust_code(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal (r"...", r#"..."#, br#"..."#)
        if b == b'r' || b == b'b' {
            if let Some((content_start, content_end, end, newlines)) = try_raw_string_span(bytes, i)
            {
                if b == b'r' && content_start <= content_end {
                    tokens.push(Token {
                        kind: TokenKind::StringLit(source[content_start..content_end].to_string()),
                        line,
                    });
                }
                line += newlines;
                i = end;
                continue;
            }
        }
        // Normal or byte string literal
        if b == b'"' || (b == b'b' && bytes.get(i + 1) == Some(&b'"')) {
            let is_byte_string = b == b'b';
            i += if is_byte_string { 2 } else { 1 };
            let start_line = line;
            let mut content = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if let Some(&esc) = bytes.get(i + 1) {
                        match esc {
                            b'\n' => {
                                line += 1;
                                i += 2;
                            }
                            b'"' => {
                                if !is_byte_string {
                                    content.push('"');
                                }
                                i += 2;
                            }
                            b'\\' => {
                                if !is_byte_string {
                                    content.push('\\');
                                }
                                i += 2;
                            }
                            b'n' => {
                                if !is_byte_string {
                                    content.push('\n');
                                }
                                i += 2;
                            }
                            b'r' => {
                                if !is_byte_string {
                                    content.push('\r');
                                }
                                i += 2;
                            }
                            b't' => {
                                if !is_byte_string {
                                    content.push('\t');
                                }
                                i += 2;
                            }
                            b'\'' => {
                                if !is_byte_string {
                                    content.push('\'');
                                }
                                i += 2;
                            }
                            b'0' => {
                                if !is_byte_string {
                                    content.push('\0');
                                }
                                i += 2;
                            }
                            _ => {
                                if let Some(ch) = source[i + 1..].chars().next() {
                                    if !is_byte_string {
                                        content.push(ch);
                                    }
                                    i += 1 + ch.len_utf8();
                                } else {
                                    i += 1;
                                }
                            }
                        }
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                let ch = source[i..].chars().next().expect("valid utf8 boundary");
                if ch == '\n' {
                    line += 1;
                }
                if !is_byte_string {
                    content.push(ch);
                }
                i += ch.len_utf8();
            }
            if !is_byte_string {
                tokens.push(Token {
                    kind: TokenKind::StringLit(content),
                    line: start_line,
                });
            }
            continue;
        }
        // Char or byte char literal (vs lifetime)
        if b == b'b' && bytes.get(i + 1) == Some(&b'\'') {
            if let Some(end) = try_char_literal_end(bytes, i + 1) {
                i = end;
                continue;
            }
        }
        if b == b'\'' {
            if let Some(end) = try_char_literal_end(bytes, i) {
                i = end;
                continue;
            }
        }
        // Identifier / keyword
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let ident = std::str::from_utf8(&bytes[start..i])
                .expect("utf8 ident")
                .to_string();
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line,
            });
            continue;
        }
        // Number literal
        if b.is_ascii_digit() {
            i += 1;
            while i < bytes.len() && (is_ident_continue(bytes[i]) || bytes[i] == b'.') {
                i += 1;
            }
            continue;
        }
        tokens.push(Token {
            kind: TokenKind::Punct(b as char),
            line,
        });
        i += 1;
    }

    tokens
}

fn cfg_all_contains_test(tokens: &[Token]) -> bool {
    let mut depth = 0usize;
    let mut item_start = 0usize;
    for (i, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokenKind::Punct('(') => depth += 1,
            TokenKind::Punct(')') => depth = depth.saturating_sub(1),
            TokenKind::Punct(',') if depth == 0 => {
                if i == item_start + 1
                    && matches!(&tokens[item_start].kind, TokenKind::Ident(id) if id == "test")
                {
                    return true;
                }
                item_start = i + 1;
            }
            _ => {}
        }
    }
    tokens.len() == item_start + 1
        && matches!(&tokens[item_start].kind, TokenKind::Ident(id) if id == "test")
}

fn match_cfg_test_attr(tokens: &[Token], idx: usize) -> Option<usize> {
    let is_punct = |pos: usize, ch: char| matches!(tokens.get(pos), Some(Token { kind: TokenKind::Punct(c), .. }) if *c == ch);
    let is_ident = |pos: usize, s: &str| matches!(tokens.get(pos), Some(Token { kind: TokenKind::Ident(id), .. }) if id == s);

    if !(is_punct(idx, '#')
        && is_punct(idx + 1, '[')
        && is_ident(idx + 2, "cfg")
        && is_punct(idx + 3, '('))
    {
        return None;
    }

    if is_ident(idx + 4, "test") && is_punct(idx + 5, ')') && is_punct(idx + 6, ']') {
        return Some(idx + 7);
    }

    if is_ident(idx + 4, "all") && is_punct(idx + 5, '(') {
        let after_all = skip_balanced_bracket_group(tokens, idx + 5, '(', ')');
        if after_all >= idx + 7
            && cfg_all_contains_test(&tokens[idx + 6..after_all - 1])
            && is_punct(after_all, ')')
            && is_punct(after_all + 1, ']')
        {
            return Some(after_all + 2);
        }
    }

    None
}

fn skip_balanced_bracket_group(tokens: &[Token], mut idx: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct(c) if c == open => depth += 1,
            TokenKind::Punct(c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    return idx + 1;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    idx
}

fn skip_attribute(tokens: &[Token], idx: usize) -> Option<usize> {
    if matches!(
        tokens.get(idx),
        Some(Token {
            kind: TokenKind::Punct('#'),
            ..
        })
    ) && matches!(
        tokens.get(idx + 1),
        Some(Token {
            kind: TokenKind::Punct('['),
            ..
        })
    ) {
        Some(skip_balanced_bracket_group(tokens, idx + 1, '[', ']'))
    } else {
        None
    }
}

fn is_item_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "mod"
            | "fn"
            | "struct"
            | "enum"
            | "union"
            | "trait"
            | "impl"
            | "macro_rules"
            | "use"
            | "type"
            | "static"
            | "const"
            | "extern"
    )
}

fn skip_cfg_test_item(tokens: &[Token], mut idx: usize) -> usize {
    while let Some(next) = skip_attribute(tokens, idx) {
        idx = next;
    }

    // Check whether decorated item starts with a module-level item keyword (after visibility/qualifiers).
    let mut probe = idx;
    while probe < tokens.len() {
        match &tokens[probe].kind {
            TokenKind::Ident(id)
                if matches!(id.as_str(), "pub" | "async" | "unsafe" | "default") =>
            {
                probe += 1;
                if id == "pub"
                    && matches!(
                        tokens.get(probe),
                        Some(Token {
                            kind: TokenKind::Punct('('),
                            ..
                        })
                    )
                {
                    probe = skip_balanced_bracket_group(tokens, probe, '(', ')');
                }
            }
            _ => break,
        }
    }

    let is_module_item = matches!(
        tokens.get(probe),
        Some(Token {
            kind: TokenKind::Ident(id),
            ..
        }) if is_item_keyword(id)
    );

    if is_module_item {
        let mut brace_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut saw_brace = false;
        while idx < tokens.len() {
            match tokens[idx].kind {
                TokenKind::Punct('(') => paren_depth += 1,
                TokenKind::Punct(')') => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::Punct('[') => bracket_depth += 1,
                TokenKind::Punct(']') => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::Punct('{') => {
                    brace_depth += 1;
                    saw_brace = true;
                }
                TokenKind::Punct('}') => {
                    brace_depth = brace_depth.saturating_sub(1);
                    idx += 1;
                    if saw_brace && brace_depth == 0 {
                        return idx;
                    }
                    continue;
                }
                TokenKind::Punct(';')
                    if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 =>
                {
                    return idx + 1;
                }
                _ => {}
            }
            idx += 1;
        }
        return idx;
    }

    // Field, block, or statement inside a struct/impl/expression
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut angle_depth = 0usize;
    let mut saw_brace = false;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct('(') => paren_depth += 1,
            TokenKind::Punct(')') => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Punct('[') => bracket_depth += 1,
            TokenKind::Punct(']') => bracket_depth = bracket_depth.saturating_sub(1),
            TokenKind::Punct('<') if brace_depth == 0 => angle_depth += 1,
            TokenKind::Punct('>') if brace_depth == 0 => {
                angle_depth = angle_depth.saturating_sub(1)
            }
            TokenKind::Punct('{') => {
                brace_depth += 1;
                saw_brace = true;
            }
            TokenKind::Punct('}') => {
                if brace_depth == 0 && !saw_brace {
                    return idx;
                }
                brace_depth = brace_depth.saturating_sub(1);
                idx += 1;
                if saw_brace && brace_depth == 0 {
                    return idx;
                }
                continue;
            }
            TokenKind::Punct(';') | TokenKind::Punct(',')
                if brace_depth == 0
                    && paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0 =>
            {
                return idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    idx
}

fn production_tokens(source: &str) -> Vec<Token> {
    let tokens = tokenize_rust_code(source);
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    while i < tokens.len() {
        if let Some(after_attr) = match_cfg_test_attr(&tokens, i) {
            i = skip_cfg_test_item(&tokens, after_attr);
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

fn find_forbidden_idents(tokens: &[Token], forbidden: &[&str]) -> Vec<(usize, String)> {
    let set: BTreeSet<&str> = forbidden.iter().copied().collect();
    let mut hits = Vec::new();
    for tok in tokens {
        if let TokenKind::Ident(name) = &tok.kind {
            if set.contains(name.as_str()) {
                hits.push((tok.line, name.clone()));
            }
        }
    }
    hits
}

fn find_test_double_types(tokens: &[Token]) -> Vec<(usize, String)> {
    let mut hits = Vec::new();
    for pair in tokens.windows(2) {
        if let (
            Token {
                kind: TokenKind::Ident(kw),
                line,
            },
            Token {
                kind: TokenKind::Ident(name),
                ..
            },
        ) = (&pair[0], &pair[1])
        {
            if (kw == "struct" || kw == "enum")
                && (name.starts_with("Mock")
                    || name.starts_with("Fake")
                    || name.starts_with("InMemory")
                    || name.starts_with("Stub"))
            {
                hits.push((*line, format!("{kw} {name}")));
            }
        }
    }
    hits
}

fn is_providers_mod_decl(tokens: &[Token], idx: usize) -> bool {
    idx > 0
        && matches!(&tokens[idx - 1].kind, TokenKind::Ident(id) if id == "mod")
        && matches!(
            tokens.get(idx + 1).map(|t| &t.kind),
            Some(TokenKind::Punct(';'))
        )
}

fn parse_workspace_members(cargo_toml: &str) -> Vec<String> {
    let value: toml::Value =
        toml::from_str(cargo_toml).expect("parse workspace Cargo.toml as TOML");
    value
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(toml::Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_package_name(cargo_toml: &str, manifest_desc: &str) -> String {
    let value: toml::Value =
        toml::from_str(cargo_toml).unwrap_or_else(|e| panic!("parse {manifest_desc} as TOML: {e}"));
    value
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| panic!("{manifest_desc}: missing [package].name"))
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn parse_workspace_dependencies(cargo_toml: &str) -> BTreeMap<String, toml::Value> {
    let value: toml::Value =
        toml::from_str(cargo_toml).expect("parse workspace Cargo.toml as TOML");
    value
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table)
        .map(|table| table.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn collect_table_internal_deps(
    table: &toml::map::Map<String, toml::Value>,
    member_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    member_dir_to_pkg: Option<&BTreeMap<PathBuf, String>>,
    workspace_deps: Option<&BTreeMap<String, toml::Value>>,
    deps: &mut BTreeSet<String>,
) {
    for (dep_key, spec) in table {
        if let Some(pkg) = spec.get("package").and_then(toml::Value::as_str) {
            if pkg.starts_with("grein-") {
                deps.insert(pkg.to_string());
            }
            continue;
        }
        if spec.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            if let Some(ws_spec) = workspace_deps.and_then(|map| map.get(dep_key)) {
                if let Some(pkg) = ws_spec.get("package").and_then(toml::Value::as_str) {
                    if pkg.starts_with("grein-") {
                        deps.insert(pkg.to_string());
                    }
                    continue;
                }
                if let (Some(ws_root), Some(map), Some(rel_dep_path)) = (
                    workspace_root,
                    member_dir_to_pkg,
                    ws_spec.get("path").and_then(toml::Value::as_str),
                ) {
                    let resolved = normalize_lexical_path(&ws_root.join(rel_dep_path));
                    if let Some(pkg) = map.get(&resolved) {
                        deps.insert(pkg.clone());
                        continue;
                    }
                }
            }
            if dep_key.starts_with("grein-") {
                deps.insert(dep_key.clone());
            }
            continue;
        }
        if let (Some(base), Some(map), Some(rel_dep_path)) = (
            member_dir,
            member_dir_to_pkg,
            spec.get("path").and_then(toml::Value::as_str),
        ) {
            let resolved = normalize_lexical_path(&base.join(rel_dep_path));
            if let Some(pkg) = map.get(&resolved) {
                deps.insert(pkg.clone());
                continue;
            }
        }
        if dep_key.starts_with("grein-") {
            deps.insert(dep_key.clone());
        }
    }
}

fn parse_cargo_internal_deps_for_sections(
    cargo_toml: &str,
    sections: &[&str],
    member_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    member_dir_to_pkg: Option<&BTreeMap<PathBuf, String>>,
    workspace_deps: Option<&BTreeMap<String, toml::Value>>,
) -> BTreeSet<String> {
    let value: toml::Value = toml::from_str(cargo_toml).expect("parse crate Cargo.toml as TOML");
    let mut deps = BTreeSet::new();
    for section in sections {
        if let Some(table) = value.get(*section).and_then(toml::Value::as_table) {
            collect_table_internal_deps(
                table,
                member_dir,
                workspace_root,
                member_dir_to_pkg,
                workspace_deps,
                &mut deps,
            );
        }
    }
    if let Some(targets) = value.get("target").and_then(toml::Value::as_table) {
        for target_spec in targets.values() {
            if let Some(target_table) = target_spec.as_table() {
                for section in sections {
                    if let Some(table) = target_table.get(*section).and_then(toml::Value::as_table)
                    {
                        collect_table_internal_deps(
                            table,
                            member_dir,
                            workspace_root,
                            member_dir_to_pkg,
                            workspace_deps,
                            &mut deps,
                        );
                    }
                }
            }
        }
    }
    deps
}

fn parse_cargo_internal_deps_with_workspace(
    cargo_toml: &str,
    member_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    member_dir_to_pkg: Option<&BTreeMap<PathBuf, String>>,
    workspace_deps: Option<&BTreeMap<String, toml::Value>>,
) -> BTreeSet<String> {
    const SECTIONS: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];
    parse_cargo_internal_deps_for_sections(
        cargo_toml,
        SECTIONS,
        member_dir,
        workspace_root,
        member_dir_to_pkg,
        workspace_deps,
    )
}

fn parse_cargo_internal_deps_with_map(
    cargo_toml: &str,
    member_dir: Option<&Path>,
    member_dir_to_pkg: Option<&BTreeMap<PathBuf, String>>,
) -> BTreeSet<String> {
    parse_cargo_internal_deps_with_workspace(cargo_toml, member_dir, None, member_dir_to_pkg, None)
}

fn parse_cargo_internal_deps(cargo_toml: &str) -> BTreeSet<String> {
    parse_cargo_internal_deps_with_map(cargo_toml, None, None)
}

fn comment_body_has_non_empty_safety(body: &str) -> bool {
    let Some(pos) = body.find("SAFETY:") else {
        return false;
    };
    !body[pos + "SAFETY:".len()..].trim().is_empty()
}

fn line_has_inline_safety_comment(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            return comment_body_has_non_empty_safety(&line[i + 2..]);
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i + 2;
            let mut depth = 1usize;
            i += 2;
            let mut body_end = bytes.len();
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    if depth == 0 {
                        body_end = i;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if comment_body_has_non_empty_safety(&line[start..body_end]) {
                return true;
            }
            continue;
        }
        if b == b'r' || b == b'b' {
            if let Some((_, _, end, _)) = try_raw_string_span(bytes, i) {
                i = end;
                continue;
            }
        }
        if b == b'"' || (b == b'b' && bytes.get(i + 1) == Some(&b'"')) {
            i += if b == b'b' { 2 } else { 1 };
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'b' && bytes.get(i + 1) == Some(&b'\'') {
            if let Some(end) = try_char_literal_end(bytes, i + 1) {
                i = end;
                continue;
            }
        }
        if b == b'\'' {
            if let Some(end) = try_char_literal_end(bytes, i) {
                i = end;
                continue;
            }
        }
        i += 1;
    }
    false
}

fn has_safety_comment(lines: &[&str], unsafe_line: usize) -> bool {
    let idx = unsafe_line.saturating_sub(1);
    if let Some(line) = lines.get(idx) {
        if line_has_inline_safety_comment(line) {
            return true;
        }
    }
    let mut cur = idx;
    let mut in_block_comment = false;
    let mut block_text = String::new();
    while cur > 0 {
        cur -= 1;
        let trimmed = lines[cur].trim();
        if in_block_comment {
            if let Some(start) = trimmed.find("/*") {
                block_text.insert_str(0, &trimmed[start + 2..]);
                in_block_comment = false;
                if comment_body_has_non_empty_safety(&block_text) {
                    return true;
                }
                block_text.clear();
            } else {
                block_text.insert(0, ' ');
                block_text.insert_str(0, trimmed);
            }
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix("//") {
            if comment_body_has_non_empty_safety(comment) {
                return true;
            }
            continue;
        }
        if let Some(comment) = trimmed
            .strip_prefix("/*")
            .and_then(|s| s.strip_suffix("*/"))
        {
            if comment_body_has_non_empty_safety(comment) {
                return true;
            }
            continue;
        }
        if let Some(without_end) = trimmed.strip_suffix("*/") {
            if let Some(start) = without_end.find("/*") {
                let prefix = without_end[..start].trim();
                if prefix.is_empty() && comment_body_has_non_empty_safety(&without_end[start + 2..])
                {
                    return true;
                }
                break;
            }
            block_text.clear();
            block_text.push_str(without_end);
            in_block_comment = true;
            continue;
        }
        if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
            continue;
        }
        break;
    }
    false
}

#[test]
fn rule_1_dip_no_ui_leakage_into_backend_engine() {
    let root = workspace_root();
    let cli_src = root.join("crates/grein-cli/src");
    let mut targets = Vec::new();
    collect_rs_files(&cli_src, &mut targets);
    assert!(
        targets.len() >= 20,
        "expected grein-cli src files to scan, found {}",
        targets.len()
    );

    const UI_BRIDGE_ALLOWLIST: &[&str] = &[
        "crates/grein-cli/src/bootstrap/adapter/",
        "crates/grein-cli/src/bootstrap/cli_dispatch.rs",
        "crates/grein-cli/src/bootstrap/exec_reload.rs",
        "crates/grein-cli/src/bootstrap/launch_menu.rs",
        "crates/grein-cli/src/bootstrap/session_runner.rs",
        "crates/grein-cli/src/doctor.rs",
        "crates/grein-cli/src/settings_cmd.rs",
        "crates/grein-cli/src/terminal/",
    ];

    let mut violations = Vec::new();
    for path in targets {
        let rel = rel_path(&root, &path);
        if is_allowlisted(&rel, UI_BRIDGE_ALLOWLIST) {
            continue;
        }
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, ident) in find_forbidden_idents(&tokens, &["grein_tui"]) {
            violations.push(format!("{rel}:{line}: forbidden `{ident}` reference"));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 1 (DIP / no UI leakage into backend engine) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_2_core_domain_purity_no_rusqlite() {
    let root = workspace_root();
    let core_src = root.join("crates/grein-core/src");
    let mut targets = Vec::new();
    collect_rs_files(&core_src, &mut targets);
    assert!(
        targets.len() >= 10,
        "expected grein-core src files to scan, found {}",
        targets.len()
    );

    const PERSISTENCE_ALLOWLIST: &[&str] = &[
        "crates/grein-core/src/storage/mod.rs",
        "crates/grein-core/src/storage/sqlite/",
        "crates/grein-core/src/prefs/store/",
    ];

    let mut violations = Vec::new();
    for path in targets {
        let rel = rel_path(&root, &path);
        if is_allowlisted(&rel, PERSISTENCE_ALLOWLIST) {
            continue;
        }
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, ident) in find_forbidden_idents(&tokens, &["rusqlite"]) {
            violations.push(format!("{rel}:{line}: forbidden `{ident}` reference"));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 2 (Core Domain Purity) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_3_ttc_004_test_double_segregation() {
    let root = workspace_root();
    let files = all_crate_src_files(&root);

    let mut violations = Vec::new();
    for path in files {
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, item) in find_test_double_types(&tokens) {
            violations.push(format!(
                "{}:{}: test double `{item}` found outside #[cfg(test)]",
                rel_path(&root, &path),
                line
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 3 (TTC-004 Test-Double Segregation) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_4_modular_file_size_ceiling_under_1000_lines() {
    let root = workspace_root();
    let files = all_crate_src_files(&root);

    let mut violations = Vec::new();
    for path in files {
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let line_count = src.lines().count();
        if line_count >= 1000 {
            violations.push(format!(
                "{}: {line_count} lines (must be strictly < 1000)",
                path.display()
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 4 (Modular File-Size Ceiling < 1,000 lines) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_5_thin_entrypoint_main_rs() {
    let root = workspace_root();
    let main_path = root.join("crates/grein-cli/src/main.rs");
    let src = fs::read_to_string(&main_path).expect("read main.rs");

    let line_count = src.lines().count();
    assert!(
        line_count < 100,
        "Rule 5 violated: main.rs is {line_count} lines (must be < 100)"
    );

    let tokens = production_tokens(&src);
    let forbidden = [
        "rusqlite",
        "SqliteStorage",
        "SqliteDagStorage",
        "UserPrefsStore",
        "Connection",
        "InteractivePtySession",
        "UnixPtySpawner",
        "PtyShellExecutor",
        "PtySpawnerPort",
        "openpty",
        "grein_acp",
        "StdioAgentDriverFactory",
        "AcpStdioDriver",
        "AgentDriver",
        "AcpSpawnConfig",
        "InProcessEngine",
        "EngineDependencies",
    ];
    let hits = find_forbidden_idents(&tokens, &forbidden);
    assert!(
        hits.is_empty(),
        "Rule 5 violated: main.rs must not directly call SQLite/PTY/ACP types: {hits:?}"
    );
    assert!(
        src.contains("grein_cli::bootstrap::run_cli"),
        "Rule 5 violated: main.rs must delegate to grein_cli::bootstrap::run_cli"
    );
}

#[test]
fn rule_6_ttc_003_terminal_tier1_hosts_no_concrete_providers() {
    let root = workspace_root();
    let mut targets = Vec::new();
    for dir in [
        "crates/grein-tui/src/terminal",
        "crates/grein-cli/src/terminal",
        "crates/grein-tui/src/link_opener",
        "crates/grein-tui/src/render",
    ] {
        collect_rs_files(&root.join(dir), &mut targets);
    }

    const PROVIDER_ALLOWLIST: &[&str] = &[
        "crates/grein-tui/src/terminal/providers/",
        "crates/grein-cli/src/terminal/providers/",
        "crates/grein-cli/src/terminal/cmd.rs",
        "crates/grein-tui/src/link_opener/providers.rs",
    ];
    const MOD_PROVIDERS_DECL_ALLOWLIST: &[&str] = &[
        "crates/grein-tui/src/terminal/mod.rs",
        "crates/grein-cli/src/terminal/mod.rs",
        "crates/grein-tui/src/link_opener/mod.rs",
    ];
    let forbidden_types = [
        "GenericXtermProvider",
        "AppleTerminalProvider",
        "ITerm2Provider",
        "GhosttyProvider",
        "KittyProvider",
        "WezTermProvider",
        "AlacrittyProvider",
        "TmuxProvider",
        "ZellijProvider",
        "AppleTerminalSetupProvider",
        "ITerm2SetupProvider",
        "GhosttySetupProvider",
        "KittySetupProvider",
        "WezTermSetupProvider",
        "AlacrittySetupProvider",
        "TmuxSetupProvider",
        "ZellijSetupProvider",
        "OsLinkOpener",
        "default_link_opener",
    ];

    let mut violations = Vec::new();
    for path in targets {
        let rel = rel_path(&root, &path);
        if is_allowlisted(&rel, PROVIDER_ALLOWLIST) {
            continue;
        }
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, ident) in find_forbidden_idents(&tokens, &forbidden_types) {
            violations.push(format!(
                "{rel}:{line}: forbidden `{ident}` reference in Tier 1 host/render"
            ));
        }
        if !rel.starts_with("crates/grein-tui/src/render/") {
            let allow_mod_decl = MOD_PROVIDERS_DECL_ALLOWLIST.contains(&rel.as_str());
            for (idx, tok) in tokens.iter().enumerate() {
                if matches!(&tok.kind, TokenKind::Ident(id) if id == "providers") {
                    if allow_mod_decl && is_providers_mod_decl(&tokens, idx) {
                        continue;
                    }
                    violations.push(format!(
                        "{rel}:{}: forbidden `providers` reference in Tier 1 host",
                        tok.line
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 6 (TTC-003 Terminal Tier 1 Hosts No Concrete Providers) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_7_ttc_005_keymap_tier1_no_target_os() {
    let root = workspace_root();
    let keymap_dir = root.join("crates/grein-tui/src/keymap");
    let mut targets = vec![
        keymap_dir.join("mod.rs"),
        keymap_dir.join("spi.rs"),
        keymap_dir.join("presets.rs"),
        root.join("crates/grein-tui/src/link_opener/mod.rs"),
        root.join("crates/grein-tui/src/terminal/osc8_backend.rs"),
    ];
    for p in &targets {
        assert!(p.is_file(), "missing {}", p.display());
    }
    collect_rs_files(&root.join("crates/grein-tui/src/app"), &mut targets);
    collect_rs_files(&root.join("crates/grein-tui/src/render"), &mut targets);

    let provider_mod = keymap_dir.join("provider/mod.rs");
    assert!(provider_mod.is_file(), "missing {}", provider_mod.display());

    let mut violations = Vec::new();
    for path in targets {
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, ident) in find_forbidden_idents(&tokens, &["target_os"]) {
            violations.push(format!(
                "{}:{}: forbidden `{ident}` conditional compilation outside keymap/provider/mod.rs",
                path.display(),
                line
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 7 (TTC-005 Keymap Tier 1 No target_os) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_8_ttc_006_engine_no_bootstrap_or_concrete_isolation_providers() {
    let root = workspace_root();
    let engine_dir = root.join("crates/grein-cli/src/engine");
    let mut targets = Vec::new();
    collect_rs_files(&engine_dir, &mut targets);
    assert!(
        targets.len() >= 10,
        "expected engine files to scan, found {}",
        targets.len()
    );

    const ENGINE_ALLOWLIST: &[&str] = &[
        // Staged migration: still references GitWorktreeDriver, GitCliInspector,
        // UnixPtySpawner, PtyShellExecutor, StdioAgentDriverFactory, SubagentWatcher,
        // and SqliteStorage in convenience constructors. RoutingWorkspaceIsolator and
        // ShadowCopyIsolator were removed from production code in I1.
        "crates/grein-cli/src/engine/in_process/mod.rs",
        // Staged migration: still references PolicyGate directly.
        "crates/grein-cli/src/engine/in_process/profile_spawn.rs",
        // Staged migration: still references PolicyGate directly.
        "crates/grein-cli/src/engine/in_process/registries.rs",
    ];
    let forbidden = [
        "PodmanCliRuntime",
        "HostIsolatedConfigProvider",
        "PodmanPodIsolationProvider",
        "profile_runtime",
        "bootstrap",
        "AgyCliQuotaProvider",
        "BootstrapPolicyResolver",
        "FrozenPluginRegistry",
        "PluginRegistryBuilder",
        "GitWorktreePlugin",
        "ShadowCopyPlugin",
        "AgyAgentPlugin",
        "ClaudeAgentPlugin",
        "CustomAcpAgentPlugin",
        "ClaudeSubagentObserver",
        "FsAgentCommandDiscoveryProvider",
        "GitWorktreeDriver",
        "ShadowCopyIsolator",
        "RoutingWorkspaceIsolator",
        "GitCliInspector",
        "UnixPtySpawner",
        "PtyShellExecutor",
        "StdioAgentDriverFactory",
        "PolicyGate",
        "SubagentWatcher",
        "SqliteStorage",
    ];
    let mut violations = Vec::new();
    for path in targets {
        let rel = rel_path(&root, &path);
        if is_allowlisted(&rel, ENGINE_ALLOWLIST) {
            continue;
        }
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for (line, ident) in find_forbidden_idents(&tokens, &forbidden) {
            violations.push(format!(
                "{rel}:{line}: forbidden `{ident}` reference inside engine/"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 8 (TTC-006 Engine No Bootstrap or Concrete Isolation Providers) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_9_workspace_crate_dag() {
    let root = workspace_root();
    let root_manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    let members = parse_workspace_members(&root_manifest);
    let workspace_deps = parse_workspace_dependencies(&root_manifest);
    assert!(
        !members.is_empty(),
        "expected workspace members in root Cargo.toml"
    );

    let allowed: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("grein-test-util", &[][..]),
        ("grein-core", &[][..]),
        ("grein-acp", &["grein-core"][..]),
        ("grein-workspace", &["grein-core"][..]),
        ("grein-tui", &["grein-core"][..]),
        (
            "grein-cli",
            &["grein-core", "grein-acp", "grein-workspace", "grein-tui"][..],
        ),
    ]);

    let mut member_manifests = Vec::new();
    let mut member_dir_to_pkg = BTreeMap::new();
    for member in &members {
        let member_dir = normalize_lexical_path(&root.join(member));
        let manifest_path = member_dir.join("Cargo.toml");
        let manifest = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", manifest_path.display()));
        let pkg = parse_package_name(&manifest, &format!("{member}/Cargo.toml"));
        member_dir_to_pkg.insert(member_dir.clone(), pkg.clone());
        member_manifests.push((member.clone(), member_dir, pkg, manifest));
    }

    let mut violations = Vec::new();
    for (member, member_dir, pkg, manifest) in member_manifests {
        let Some(allowed_deps) = allowed.get(pkg.as_str()) else {
            violations.push(format!(
                "{member}: crate `{pkg}` is not registered in rule_9_workspace_crate_dag"
            ));
            continue;
        };
        if pkg == "grein-test-util" {
            let parsed: toml::Value =
                toml::from_str(&manifest).expect("parse grein-test-util Cargo.toml");
            let is_unpublished = parsed
                .get("package")
                .and_then(|p| p.get("publish"))
                .and_then(toml::Value::as_bool)
                == Some(false);
            if !is_unpublished {
                violations.push(format!(
                    "{member}/Cargo.toml: dev-only crate `grein-test-util` must set `publish = false`"
                ));
            }
        }
        for dep in parse_cargo_internal_deps_for_sections(
            &manifest,
            &["dependencies", "build-dependencies"],
            Some(&member_dir),
            Some(&root),
            Some(&member_dir_to_pkg),
            Some(&workspace_deps),
        ) {
            if !allowed_deps.contains(&dep.as_str()) {
                violations.push(format!(
                    "{member}/Cargo.toml: forbidden internal dependency `{dep}` for `{pkg}` (allowed: {allowed_deps:?})"
                ));
            }
        }
        for dep in parse_cargo_internal_deps_for_sections(
            &manifest,
            &["dev-dependencies"],
            Some(&member_dir),
            Some(&root),
            Some(&member_dir_to_pkg),
            Some(&workspace_deps),
        ) {
            let allowed_dev = allowed_deps.contains(&dep.as_str())
                || (pkg != "grein-test-util" && dep == "grein-test-util");
            if !allowed_dev {
                violations.push(format!(
                    "{member}/Cargo.toml: forbidden internal dev-dependency `{dep}` for `{pkg}` (allowed: {allowed_deps:?} plus grein-test-util)"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 9 (Workspace Crate Dependency DAG) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn rule_10_production_safety_comments() {
    let root = workspace_root();
    let files = all_crate_src_files(&root);

    let mut violations = Vec::new();
    for path in files {
        if is_dedicated_test_submodule(&path) {
            verify_dedicated_test_file_is_cfg_test_gated(&path);
            continue;
        }
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let lines: Vec<&str> = src.lines().collect();
        let tokens = production_tokens(&src);
        let rel = rel_path(&root, &path);
        for tok in tokens {
            if matches!(&tok.kind, TokenKind::Ident(id) if id == "unsafe")
                && !has_safety_comment(&lines, tok.line)
            {
                violations.push(format!(
                    "{rel}:{}: production `unsafe` missing immediately preceding `// SAFETY:` comment",
                    tok.line
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Rule 10 (Production SAFETY Comments) violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn scanner_self_check_distinguishes_production_vs_cfg_test_and_comments() {
    let sample = r#"
        use std::sync::Arc;

        // struct MockCommentOnly { }
        const DOC: &str = "struct FakeInString {} grein_tui::Ignore rusqlite::Ignore";

        pub struct ProductionWatch {
            #[cfg(test)]
            pub(super) state: Arc<std::sync::Mutex<Vec<String>>>,
        }

        pub fn leaked() {
            let _ = grein_tui::ThemePalette::default();
        }

        pub struct InMemoryProdLeak;
        pub enum StubProdEnumLeak { A }

        #[cfg(any(test, feature = "test-utils"))]
        pub struct MockAnyCfgLeak;

        #[cfg(all(test, unix))]
        mod unix_tests {
            struct StubAllowedInAllTest;
        }

        #[cfg(test)]
        mod tests {
            use grein_tui::ThemePalette;
            use rusqlite::Connection;

            struct MockInsideCfgTest;
            struct FakeInsideCfgTest;
            struct InMemoryInsideCfgTest;
        }
    "#;

    let tokens = production_tokens(sample);
    assert_eq!(
        find_forbidden_idents(&tokens, &["grein_tui"]),
        vec![(13, "grein_tui".to_string())]
    );
    assert!(find_forbidden_idents(&tokens, &["rusqlite"]).is_empty());
    assert_eq!(
        find_test_double_types(&tokens),
        vec![
            (16, "struct InMemoryProdLeak".to_string()),
            (17, "enum StubProdEnumLeak".to_string()),
            (20, "struct MockAnyCfgLeak".to_string()),
        ]
    );

    let fake_gated = tokenize_rust_code("// #[cfg(test)]\nmod tests_fake;\n");
    assert!(!has_cfg_test_mod_decl(&fake_gated, "tests_fake"));
    let real_gated =
        tokenize_rust_code("#[cfg(all(unix, test))]\n#[allow(dead_code)]\nmod tests_real;\n");
    assert!(has_cfg_test_mod_decl(&real_gated, "tests_real"));
    assert!(is_dedicated_test_submodule(Path::new(
        "crates/grein-cli/src/test_bind.rs"
    )));
    let pub_crate_gated = tokenize_rust_code("#[cfg(test)]\npub(crate) mod test_bind;\n");
    assert!(has_cfg_test_mod_decl(&pub_crate_gated, "test_bind"));
    let pub_crate_ungated = tokenize_rust_code("pub(crate) mod test_bind;\n");
    assert!(!has_cfg_test_mod_decl(&pub_crate_ungated, "test_bind"));
    let pub_crate_any_cfg =
        tokenize_rust_code("#[cfg(any(test, feature = \"x\"))]\npub(crate) mod test_bind;\n");
    assert!(!has_cfg_test_mod_decl(&pub_crate_any_cfg, "test_bind"));

    let nested_any_cfg = tokenize_rust_code(
        "#[cfg(all(any(feature = \"x\", test), unix))]\n#[path = \"tests_nested.rs\"]\nmod tests_nested;\n",
    );
    assert!(!has_cfg_test_path_mod_decl(
        &nested_any_cfg,
        "tests_nested.rs"
    ));
    let block_comment_cfg = tokenize_rust_code(
        "/* #[cfg(test)] */\n#[path = \"tests_comment.rs\"]\nmod tests_comment;\n",
    );
    assert!(!has_cfg_test_path_mod_decl(
        &block_comment_cfg,
        "tests_comment.rs"
    ));
    let raw_string_path = tokenize_rust_code(
        "#[cfg(test)]\nconst S: &str = r#\"#[path = \"tests_raw.rs\"] mod tests_raw;\"#;\n",
    );
    assert!(!has_cfg_test_path_mod_decl(
        &raw_string_path,
        "tests_raw.rs"
    ));
    let valid_path_gated =
        tokenize_rust_code("#[cfg(test)]\n#[path = \"tests_ok.rs\"]\nmod tests_ok;\n");
    assert!(has_cfg_test_path_mod_decl(&valid_path_gated, "tests_ok.rs"));
    let valid_path_reversed = tokenize_rust_code(
        "#[path = \"tests_rev.rs\"]\n#[cfg(all(test, unix))]\npub(crate) mod tests_rev;\n",
    );
    assert!(has_cfg_test_path_mod_decl(
        &valid_path_reversed,
        "tests_rev.rs"
    ));

    let escaped_quote_tokens =
        production_tokens("fn f() { let _ = '\\''; let _ = grein_tui::Leak; }");
    assert_eq!(
        find_forbidden_idents(&escaped_quote_tokens, &["grein_tui"]),
        vec![(1, "grein_tui".to_string())]
    );

    let safety_ok = [
        "// SAFETY: valid proof",
        "#[allow(clippy::all)]",
        "unsafe { }",
    ];
    assert!(has_safety_comment(&safety_ok, 3));
    let safety_missing = ["let x = 1;", "unsafe { }"];
    assert!(!has_safety_comment(&safety_missing, 2));
    let safety_string = ["let s = \"SAFETY: not a comment\";", "unsafe { }"];
    assert!(!has_safety_comment(&safety_string, 2));
    let safety_empty = ["// SAFETY:   ", "unsafe { }"];
    assert!(!has_safety_comment(&safety_empty, 2));
    let safety_block = ["/* SAFETY: valid block proof */", "unsafe { }"];
    assert!(has_safety_comment(&safety_block, 2));
    let safety_block_empty = ["/* SAFETY: */", "unsafe { }"];
    assert!(!has_safety_comment(&safety_block_empty, 2));
    let safety_multiline = [
        "/*",
        " * SAFETY: upheld across boundary",
        " */",
        "unsafe { }",
    ];
    assert!(has_safety_comment(&safety_multiline, 4));
    let safety_inline = ["/* SAFETY: inline */ unsafe { }"];
    assert!(has_safety_comment(&safety_inline, 1));
    let safety_inline_str = ["let _ = \"SAFETY: fake\"; unsafe { }"];
    assert!(!has_safety_comment(&safety_inline_str, 1));

    let deps = parse_cargo_internal_deps(
        "[dependencies]\n\
         grein-core = { path = \"../grein-core\" }\n\
         evil = { path = \"../grein-cli\", package = \"grein-cli\" }\n\
         [build-dependencies]\n\
         grein-acp = { path = \"../grein-acp\" }\n\
         [target.'cfg(unix)'.dev-dependencies]\n\
         grein-workspace = { path = \"../grein-workspace\" }\n\
         [target.'cfg(unix)'.dependencies.grein-tui]\n\
         path = \"../grein-tui\"\n",
    );
    assert!(deps.contains("grein-core"));
    assert!(deps.contains("grein-cli"));
    assert!(deps.contains("grein-acp"));
    assert!(deps.contains("grein-workspace"));
    assert!(deps.contains("grein-tui"));

    let mut dir_map = BTreeMap::new();
    dir_map.insert(
        normalize_lexical_path(Path::new("/ws/crates/custom-dir")),
        "grein-cli".to_string(),
    );
    let mapped_deps = parse_cargo_internal_deps_with_map(
        "[dependencies]\nhelper = { path = \"../custom-dir\" }\n",
        Some(Path::new("/ws/crates/grein-core")),
        Some(&dir_map),
    );
    assert!(mapped_deps.contains("grein-cli"));

    let ws_deps = parse_workspace_dependencies(
        "[workspace.dependencies]\n\
         evil_alias = { path = \"crates/grein-cli\", package = \"grein-cli\" }\n\
         ws_path_alias = { path = \"crates/custom-dir\" }\n\
         grein-core = { path = \"crates/grein-core\" }\n\
         serde = \"1\"\n",
    );
    let resolved_ws_deps = parse_cargo_internal_deps_with_workspace(
        "[dependencies]\n\
         evil_alias = { workspace = true }\n\
         ws_path_alias = { workspace = true }\n\
         grein-core = { workspace = true }\n\
         serde = { workspace = true }\n",
        Some(Path::new("/ws/crates/grein-acp")),
        Some(Path::new("/ws")),
        Some(&dir_map),
        Some(&ws_deps),
    );
    assert!(resolved_ws_deps.contains("grein-cli"));
    assert!(resolved_ws_deps.contains("grein-core"));
    assert!(!resolved_ws_deps.contains("serde"));
    let ws_path_only = parse_cargo_internal_deps_with_workspace(
        "[dependencies]\nws_path_alias = { workspace = true }\n",
        Some(Path::new("/ws/crates/grein-acp")),
        Some(Path::new("/ws")),
        Some(&dir_map),
        Some(&ws_deps),
    );
    assert_eq!(ws_path_only, BTreeSet::from(["grein-cli".to_string()]));
}
