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
    if file_name == "tests.rs" || file_name.starts_with("tests_") || file_name.ends_with("_tests.rs")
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
            if matches!(tokens.get(probe), Some(Token { kind: TokenKind::Ident(id), .. }) if id == "mod")
                && matches!(tokens.get(probe + 1), Some(Token { kind: TokenKind::Ident(id), .. }) if id == expected_mod_name)
                && matches!(tokens.get(probe + 2), Some(Token { kind: TokenKind::Punct(';'), .. }))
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

fn has_cfg_test_path_mod_decl(src: &str, file_name: &str) -> bool {
    let expected_path_attr = format!("path = \"{file_name}\"");
    let lines: Vec<&str> = src
        .lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .collect();
    for (idx, line) in lines.iter().enumerate() {
        let is_cfg_test = *line == "#[cfg(test)]"
            || line
                .strip_prefix("#[cfg(all(")
                .and_then(|s| s.strip_suffix("))]"))
                .is_some_and(|args| args.split(',').any(|arg| arg.trim() == "test"));
        if !is_cfg_test {
            continue;
        }
        let mut saw_matching_path = false;
        for next in lines.iter().skip(idx + 1) {
            if next.is_empty() {
                continue;
            }
            if next.starts_with("#[") {
                if next.contains(&expected_path_attr) {
                    saw_matching_path = true;
                }
                continue;
            }
            if saw_matching_path && next.starts_with("mod ") && next.ends_with(';') {
                return true;
            }
            break;
        }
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
        let owner_src = fs::read_to_string(owner)
            .unwrap_or_else(|e| panic!("read {}: {e}", owner.display()));
        let owner_tokens = tokenize_rust_code(&owner_src);
        has_cfg_test_mod_decl(&owner_tokens, &expected_mod_name)
            || has_cfg_test_path_mod_decl(&owner_src, file_name)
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
                if has_cfg_test_path_mod_decl(&owner_src, file_name) {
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

fn try_raw_string_end(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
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
                return Some((i + 1 + hashes, newlines));
            }
        }
        i += 1;
    }
    Some((bytes.len(), newlines))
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
        let mut i = start + 2;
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
        if (b == b'r' || b == b'b') && try_raw_string_end(bytes, i).is_some() {
            let (end, newlines) = try_raw_string_end(bytes, i).unwrap();
            line += newlines;
            i = end;
            continue;
        }
        // Normal or byte string literal
        if b == b'"' || (b == b'b' && bytes.get(i + 1) == Some(&b'"')) {
            i += if b == b'b' { 2 } else { 1 };
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        line += 1;
                    }
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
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
    if matches!(tokens.get(idx), Some(Token { kind: TokenKind::Punct('#'), .. }))
        && matches!(tokens.get(idx + 1), Some(Token { kind: TokenKind::Punct('['), .. }))
    {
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
                TokenKind::Punct(';') if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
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
            TokenKind::Punct('>') if brace_depth == 0 => angle_depth = angle_depth.saturating_sub(1),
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
                if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 =>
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
    let mut members = Vec::new();
    let mut in_workspace = false;
    let mut in_members = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_workspace = line == "[workspace]";
            in_members = false;
            continue;
        }
        if !in_workspace {
            continue;
        }
        if let Some(rest) = line.strip_prefix("members") {
            let trimmed = rest.trim();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                in_members = true;
                for part in after_eq.split('"').skip(1).step_by(2) {
                    members.push(part.to_string());
                }
                if after_eq.contains(']') {
                    in_members = false;
                }
            }
            continue;
        }
        if in_members {
            for part in line.split('"').skip(1).step_by(2) {
                members.push(part.to_string());
            }
            if line.contains(']') {
                in_members = false;
            }
        }
    }
    members
}

fn is_dependency_section(header: &str) -> Option<&str> {
    if matches!(
        header,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    ) {
        return None;
    }
    for prefix in [
        "dependencies.",
        "dev-dependencies.",
        "build-dependencies.",
    ] {
        if let Some(pkg) = header.strip_prefix(prefix) {
            return Some(pkg.trim_matches('"').trim_matches('\''));
        }
    }
    None
}

fn is_dependency_table_header(header: &str) -> bool {
    matches!(
        header,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    ) || (header.starts_with("target.")
        && (header.ends_with(".dependencies")
            || header.ends_with(".dev-dependencies")
            || header.ends_with(".build-dependencies")))
}

fn parse_cargo_internal_deps(cargo_toml: &str) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let mut in_dep_section = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let header = header.trim();
            if let Some(sub_dep) = is_dependency_section(header) {
                if sub_dep.starts_with("grein-") {
                    deps.insert(sub_dep.to_string());
                }
                in_dep_section = false;
            } else {
                in_dep_section = is_dependency_table_header(header);
            }
            continue;
        }
        if in_dep_section {
            if let Some((key, _)) = line.split_once('=') {
                let dep = key.trim().trim_matches('"').trim_matches('\'');
                if dep.starts_with("grein-") {
                    deps.insert(dep.to_string());
                }
            }
        }
    }
    deps
}

fn has_safety_comment(lines: &[&str], unsafe_line: usize) -> bool {
    let idx = unsafe_line.saturating_sub(1);
    if let Some(line) = lines.get(idx) {
        if line.contains("SAFETY:") {
            return true;
        }
    }
    let mut cur = idx;
    while cur > 0 {
        cur -= 1;
        let trimmed = lines[cur].trim();
        if trimmed.starts_with("//") {
            if trimmed.contains("SAFETY:") {
                return true;
            }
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
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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

    const ENGINE_ALLOWLIST: &[&str] = &[];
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
            violations.push(format!("{rel}:{line}: forbidden `{ident}` reference inside engine/"));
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
    assert!(
        !members.is_empty(),
        "expected workspace members in root Cargo.toml"
    );

    let allowed: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("grein-core", &[][..]),
        ("grein-acp", &["grein-core"][..]),
        ("grein-workspace", &["grein-core"][..]),
        ("grein-tui", &["grein-core"][..]),
        (
            "grein-cli",
            &["grein-core", "grein-acp", "grein-workspace", "grein-tui"][..],
        ),
    ]);

    let mut violations = Vec::new();
    for member in members {
        let pkg = member.rsplit('/').next().unwrap_or(&member);
        let Some(allowed_deps) = allowed.get(pkg) else {
            violations.push(format!(
                "{member}: crate `{pkg}` is not registered in rule_9_workspace_crate_dag"
            ));
            continue;
        };
        let manifest_path = root.join(&member).join("Cargo.toml");
        let manifest = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", manifest_path.display()));
        for dep in parse_cargo_internal_deps(&manifest) {
            if !allowed_deps.contains(&dep.as_str()) {
                violations.push(format!(
                    "{member}/Cargo.toml: forbidden internal dependency `{dep}` for `{pkg}` (allowed: {allowed_deps:?})"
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
    let real_gated = tokenize_rust_code("#[cfg(all(unix, test))]\n#[allow(dead_code)]\nmod tests_real;\n");
    assert!(has_cfg_test_mod_decl(&real_gated, "tests_real"));

    let safety_ok = ["// SAFETY: valid proof", "#[allow(clippy::all)]", "unsafe { }"];
    assert!(has_safety_comment(&safety_ok, 3));
    let safety_missing = ["let x = 1;", "unsafe { }"];
    assert!(!has_safety_comment(&safety_missing, 2));

    let deps = parse_cargo_internal_deps(
        "[dependencies]\ngrein-core = { path = \"../grein-core\" }\n[target.'cfg(unix)'.dev-dependencies]\ngrein-cli = { path = \"../grein-cli\" }\n",
    );
    assert!(deps.contains("grein-core"));
    assert!(deps.contains("grein-cli"));
}
