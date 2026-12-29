use super::shell::{
    collect_subcommands, has_forbidden_shell_operator, shell_words_checked, split_top_level_pipes,
};
use super::wrappers::{is_env_assignment, subcommand_candidates};
use super::SecurityPolicy;

pub(super) const DEFAULT_SAFE_COMMAND_PREFIXES: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "rg",
    "grep",
    "find",
    "wc",
    "pwd",
    "which",
    "echo",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git branch",
    "git rev-parse",
    "cargo check",
    "cargo test",
    "nix flake check",
];

const INTERPRETER_OR_WRAPPER_BINS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "ash",
    "busybox",
    "python",
    "python3",
    "node",
    "perl",
    "ruby",
    "sudo",
    "env",
    "xargs",
    "find",
    "command",
    "exec",
    "nohup",
    "nice",
    "time",
    "timeout",
    "stdbuf",
    "eval",
    "doas",
    "pkexec",
    "su",
    "strace",
    "ltrace",
    "ionice",
    "chrt",
    "taskset",
    "setsid",
    "watch",
    "builtin",
    "source",
    ".",
    "awk",
    "gawk",
    "mawk",
    "osascript",
    "pwsh",
    "powershell",
];

fn is_shell_prefix_or_keyword(token: &str, base_lower: &str) -> bool {
    is_env_assignment(token)
        || token.contains('=')
        || token.starts_with(['!', '{', '}', '(', ')', '\'', '"', '\\'])
        || matches!(
            base_lower,
            "if" | "then"
                | "elif"
                | "else"
                | "fi"
                | "case"
                | "esac"
                | "for"
                | "while"
                | "until"
                | "select"
                | "do"
                | "done"
                | "function"
                | "coproc"
                | "[["
        )
}

fn wildcard_matches_with(pattern: &str, candidate: &str, eq: fn(char, char) -> bool) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = candidate.chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);

    while ti < txt.len() {
        if pi < pat.len() && eq(pat[pi], txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

pub(super) fn wildcard_matches_ci(pattern: &str, candidate: &str) -> bool {
    let pattern = pattern.trim();
    let candidate = candidate.trim();
    if pattern.is_empty() {
        return false;
    }
    if candidate.is_empty() {
        return pattern.chars().all(|c| c == '*');
    }
    wildcard_matches_with(pattern, candidate, |a, b| a.eq_ignore_ascii_case(&b))
}

pub(super) fn extract_base_command(cmd: &str) -> String {
    let normalized = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = normalized.split_whitespace();
    let Some(first) = parts.next() else {
        return String::new();
    };
    let first_lower = first.to_ascii_lowercase();
    let first_base = first_lower.rsplit('/').next().unwrap_or(&first_lower);
    if is_shell_prefix_or_keyword(first, first_base)
        || INTERPRETER_OR_WRAPPER_BINS.contains(&first_base)
        || first_base.starts_with("python")
    {
        return normalized;
    }

    const SUBCOMMAND_TOOLS: &[&str] = &[
        "git",
        "cargo",
        "nix",
        "docker",
        "kubectl",
        "npm",
        "pnpm",
        "yarn",
        "gh",
        "rustup",
        "systemctl",
    ];
    if SUBCOMMAND_TOOLS.contains(&first_base) {
        if let Some(second) = parts.next() {
            if second.starts_with('-') {
                return normalized;
            }
            return format!("{first_base} {}", second.to_ascii_lowercase());
        }
    }
    first_lower
}

pub(super) fn is_command_denied(
    deny_patterns: &[String],
    cmd: &str,
    fail_closed_on_parse_error: bool,
) -> bool {
    if deny_patterns.is_empty() {
        return false;
    }
    let normalized_cmd = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    if deny_patterns
        .iter()
        .any(|pattern| command_matches(pattern, cmd) || command_matches(pattern, &normalized_cmd))
    {
        return true;
    }

    let mut subcommands = Vec::new();
    if collect_subcommands(cmd, &mut subcommands).is_none() {
        return fail_closed_on_parse_error;
    }

    for seg in subcommands {
        let Some(candidates) = subcommand_candidates(&seg) else {
            return fail_closed_on_parse_error;
        };
        if candidates.iter().any(|cand| {
            deny_patterns
                .iter()
                .any(|pattern| command_matches(pattern, cand))
        }) {
            return true;
        }
    }
    false
}

pub(super) fn is_command_allowed(policy: &SecurityPolicy, cmd: &str) -> bool {
    if has_forbidden_shell_operator(cmd) {
        return false;
    }
    let Some(segments) = split_top_level_pipes(cmd) else {
        return false;
    };
    segments
        .into_iter()
        .all(|seg| segment_is_allowed(policy, seg))
}

fn segment_is_allowed(policy: &SecurityPolicy, seg: &str) -> bool {
    policy
        .allow_commands()
        .iter()
        .chain(policy.allowed_command_prefixes().iter())
        .any(|pattern| {
            command_matches(pattern, seg) && !is_unsafe_command_for_pattern(pattern, seg)
        })
}

trait CommandSafetyRule: Send + Sync {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool;
}

struct FindSafetyRule;

impl CommandSafetyRule for FindSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        is_unsafe_find_for_pattern(pattern, seg, words)
    }
}

struct RgSafetyRule;

impl CommandSafetyRule for RgSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        command_matches("rg", seg)
            && !pattern.contains("--pre")
            && words.iter().any(|tok| {
                tok == "--pre"
                    || tok == "--pre-glob"
                    || tok.starts_with("--pre=")
                    || tok.starts_with("--pre-glob=")
            })
    }
}

fn words_match_prefix(words: &[String], expected: &[&str]) -> bool {
    let Some((first_exp, rest_exp)) = expected.split_first() else {
        return false;
    };
    let Some((first_word, rest_words)) = words.split_first() else {
        return false;
    };
    let first_base = first_word.rsplit('/').next().unwrap_or(first_word);
    first_base == *first_exp
        && rest_words.len() >= rest_exp.len()
        && rest_words
            .iter()
            .zip(rest_exp.iter())
            .all(|(actual, exp)| actual == exp)
}

struct GitDiffShowSafetyRule;

impl CommandSafetyRule for GitDiffShowSafetyRule {
    fn is_unsafe(&self, pattern: &str, _seg: &str, words: &[String]) -> bool {
        let is_git_read = words_match_prefix(words, &["git", "diff"])
            || words_match_prefix(words, &["git", "show"])
            || words_match_prefix(words, &["git", "log"]);
        if !is_git_read {
            return false;
        }
        words.iter().any(|tok| {
            if tok == "--output" || tok.starts_with("--output=") {
                !pattern.contains("--output")
            } else if tok == "--ext-diff" {
                !pattern.contains("--ext-diff")
            } else if tok == "--textconv" {
                !pattern.contains("--textconv")
            } else {
                false
            }
        })
    }
}

struct GitBranchSafetyRule;

impl CommandSafetyRule for GitBranchSafetyRule {
    fn is_unsafe(&self, pattern: &str, _seg: &str, words: &[String]) -> bool {
        words_match_prefix(words, &["git", "branch"]) && is_unsafe_git_branch(pattern, words)
    }
}

struct CargoSafetyRule;

impl CommandSafetyRule for CargoSafetyRule {
    fn is_unsafe(&self, pattern: &str, _seg: &str, words: &[String]) -> bool {
        if !(words_match_prefix(words, &["cargo", "check"])
            || words_match_prefix(words, &["cargo", "test"]))
        {
            return false;
        }
        let cargo_args = match words.iter().position(|t| t == "--") {
            Some(pos) => &words[..pos],
            None => words,
        };
        cargo_args.iter().any(|tok| {
            if tok == "--config" || tok.starts_with("--config=") {
                !pattern.contains("--config")
            } else if tok == "--manifest-path" || tok.starts_with("--manifest-path=") {
                !pattern.contains("--manifest-path")
            } else if tok.starts_with('-') && tok != "-" && !tok.starts_with("--") {
                if pattern.contains("-Z") {
                    return false;
                }
                for ch in tok[1..].chars() {
                    if ch == 'Z' {
                        return true;
                    }
                    if matches!(ch, 'p' | 'F' | 'j') {
                        break;
                    }
                }
                false
            } else {
                false
            }
        })
    }
}

fn is_readonly_nix_flake_check_flag(tok: &str) -> bool {
    if matches!(
        tok,
        "--no-build"
            | "--keep-going"
            | "--all-systems"
            | "--show-trace"
            | "-L"
            | "--print-build-logs"
            | "-v"
            | "-vv"
            | "--quiet"
            | "--offline"
            | "--no-write-lock-file"
            | "--no-update-lock-file"
            | "--json"
    ) {
        return true;
    }
    if let Some(short) = tok.strip_prefix('-') {
        return !short.is_empty() && !short.starts_with('-') && short.chars().all(|c| c == 'v');
    }
    false
}

fn is_safe_local_flake_ref(tok: &str) -> bool {
    if tok == "." {
        return true;
    }
    let Some(rest) = tok.strip_prefix("./") else {
        return false;
    };
    !rest.contains('?') && !rest.split(['/', '#']).any(|seg| seg == "..")
}

struct NixFlakeSafetyRule;

impl CommandSafetyRule for NixFlakeSafetyRule {
    fn is_unsafe(&self, _pattern: &str, _seg: &str, words: &[String]) -> bool {
        if !words_match_prefix(words, &["nix", "flake", "check"]) {
            return false;
        }
        let mut after_double_dash = false;
        let mut saw_flake_ref = false;
        for tok in words.get(3..).unwrap_or(&[]) {
            if !after_double_dash && tok == "--" {
                after_double_dash = true;
                continue;
            }
            if !after_double_dash && tok.starts_with('-') {
                if !is_readonly_nix_flake_check_flag(tok) {
                    return true;
                }
                continue;
            }
            if saw_flake_ref || !is_safe_local_flake_ref(tok) {
                return true;
            }
            saw_flake_ref = true;
        }
        false
    }
}

static COMMAND_SAFETY_RULES: &[&dyn CommandSafetyRule] = &[
    &FindSafetyRule,
    &RgSafetyRule,
    &GitDiffShowSafetyRule,
    &GitBranchSafetyRule,
    &CargoSafetyRule,
    &NixFlakeSafetyRule,
];

fn is_unsafe_command_for_pattern(pattern: &str, seg: &str) -> bool {
    let Some(words) = shell_words_checked(seg) else {
        return true;
    };
    COMMAND_SAFETY_RULES
        .iter()
        .any(|rule| rule.is_unsafe(pattern, seg, &words))
}

#[cfg(test)]
pub(super) fn is_unsafe_command_for_pattern_for_test(pattern: &str, seg: &str) -> bool {
    is_unsafe_command_for_pattern(pattern, seg)
}

fn is_unsafe_find_for_pattern(pattern: &str, seg: &str, words: &[String]) -> bool {
    if !command_matches("find", seg) {
        return false;
    }
    words.iter().any(|tok| {
        let is_dangerous = matches!(
            tok.as_str(),
            "-exec"
                | "-execdir"
                | "-ok"
                | "-okdir"
                | "-delete"
                | "-fprint"
                | "-fprint0"
                | "-fprintf"
                | "-fls"
        );
        is_dangerous && !pattern.contains(tok.as_str())
    })
}

fn is_readonly_git_branch_flag(tok: &str) -> bool {
    if matches!(
        tok,
        "--list"
            | "--show-current"
            | "-a"
            | "--all"
            | "-r"
            | "--remotes"
            | "-v"
            | "-vv"
            | "--verbose"
    ) {
        return true;
    }
    if let Some(short) = tok.strip_prefix('-') {
        return !short.is_empty()
            && !short.starts_with('-')
            && short.chars().all(|c| matches!(c, 'a' | 'r' | 'v'));
    }
    false
}

fn is_unsafe_git_branch(pattern: &str, words: &[String]) -> bool {
    if !pattern.split_whitespace().eq(["git", "branch"]) {
        return false;
    }
    let rest = words.get(2..).unwrap_or(&[]);
    let has_list = rest.iter().any(|t| t == "--list");
    for tok in rest {
        if tok.starts_with('-') {
            if !is_readonly_git_branch_flag(tok) {
                return true;
            }
        } else if !has_list {
            return true;
        }
    }
    false
}

/// Matches a command against a pattern. Supports `*` wildcards (internal or trailing);
/// patterns without a trailing `*` match either the full command or up to a whitespace boundary.
pub(super) fn command_matches(pattern: &str, cmd: &str) -> bool {
    let pattern = pattern.trim();
    let cmd = cmd.trim();
    if pattern.is_empty() {
        return false;
    }
    if !pattern.contains('*') {
        return match cmd.strip_prefix(pattern) {
            Some(rest) => rest.is_empty() || rest.starts_with(char::is_whitespace),
            None => false,
        };
    }
    if pattern.ends_with('*') {
        return wildcard_matches_with(pattern, cmd, |a, b| a == b);
    }
    if wildcard_matches_with(pattern, cmd, |a, b| a == b) {
        return true;
    }
    for (idx, ch) in cmd.char_indices() {
        if ch.is_whitespace() && wildcard_matches_with(pattern, &cmd[..idx], |a, b| a == b) {
            return true;
        }
    }
    false
}
