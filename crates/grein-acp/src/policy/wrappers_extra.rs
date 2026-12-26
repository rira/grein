use super::wrappers::{
    short_bundle_takes_next_arg, word_basename, FlagSkipWrapper, WrapperUnwrap, WrapperUnwrapper,
};

pub(super) struct SuUnwrapper;

impl WrapperUnwrapper for SuUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "su" {
            return None;
        }
        let mut cur = idx + 1;
        let mut double_dash_idx: Option<usize> = None;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" && double_dash_idx.is_none() {
                double_dash_idx = Some(cur);
                cur += 1;
                continue;
            }
            if matches!(tok, "-c" | "--command" | "--session-command") {
                return match words.get(cur + 1) {
                    Some(payload) => Some(WrapperUnwrap::Reparse(payload.clone())),
                    None if double_dash_idx.is_none_or(|dd| cur == dd + 1) => {
                        Some(WrapperUnwrap::FailClosed)
                    }
                    None => None,
                };
            }
            if let Some(payload) = tok
                .strip_prefix("--command=")
                .or_else(|| tok.strip_prefix("--session-command="))
            {
                return Some(WrapperUnwrap::Reparse(payload.to_string()));
            }
            if matches!(
                tok,
                "-s" | "--shell"
                    | "-g"
                    | "--group"
                    | "-G"
                    | "--supp-group"
                    | "-w"
                    | "--whitelist-environment"
            ) {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') && tok != "-" && !tok.starts_with("--") {
                let mut chars = tok[1..].chars();
                let mut consumed_next = false;
                while let Some(ch) = chars.next() {
                    if ch == 'c' {
                        let after = chars.as_str();
                        return if !after.is_empty() {
                            Some(WrapperUnwrap::Reparse(after.to_string()))
                        } else {
                            match words.get(cur + 1) {
                                Some(payload) => Some(WrapperUnwrap::Reparse(payload.clone())),
                                None if double_dash_idx.is_none_or(|dd| cur == dd + 1) => {
                                    Some(WrapperUnwrap::FailClosed)
                                }
                                None => None,
                            }
                        };
                    }
                    if matches!(ch, 's' | 'g' | 'G' | 'w') {
                        consumed_next = chars.as_str().is_empty();
                        break;
                    }
                }
                cur += if consumed_next { 2 } else { 1 };
                continue;
            }
            cur += 1;
        }
        None
    }
}

pub(super) struct WatchUnwrapper;

impl WrapperUnwrapper for WatchUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "watch" {
            return None;
        }
        let mut cur = idx + 1;
        let mut exec_mode = false;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-x" | "--exec") {
                exec_mode = true;
                cur += 1;
                continue;
            }
            if matches!(tok, "-n" | "--interval") {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') && tok != "-" && !tok.starts_with("--") {
                let mut chars = tok[1..].chars();
                let mut consumed_next = false;
                while let Some(ch) = chars.next() {
                    if ch == 'x' {
                        exec_mode = true;
                    } else if ch == 'n' {
                        consumed_next = chars.as_str().is_empty();
                        break;
                    }
                }
                cur += if consumed_next { 2 } else { 1 };
                continue;
            }
            if tok.starts_with("--") {
                cur += 1;
                continue;
            }
            break;
        }
        if cur >= words.len() {
            return None;
        }
        if exec_mode {
            let quoted = words[cur..]
                .iter()
                .map(|arg| shell_words::quote(arg))
                .collect::<Vec<_>>()
                .join(" ");
            return Some(WrapperUnwrap::Reparse(quoted));
        }
        Some(WrapperUnwrap::Reparse(words[cur..].join(" ")))
    }
}

pub(super) struct TasksetUnwrapper;

impl WrapperUnwrapper for TasksetUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "taskset" {
            return None;
        }
        let mut cur = idx + 1;
        let mut has_cpu_list = false;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-p" | "--pid") {
                return None;
            }
            if matches!(tok, "-c" | "--cpu-list") {
                has_cpu_list = true;
                cur += 2;
                continue;
            }
            if tok.starts_with("--cpu-list=") {
                has_cpu_list = true;
                cur += 1;
                continue;
            }
            if tok.starts_with('-') && !tok.starts_with("--") {
                if let Some(c_pos) = tok[1..].find('c') {
                    has_cpu_list = true;
                    cur += if tok[1 + c_pos + 1..].is_empty() {
                        2
                    } else {
                        1
                    };
                } else {
                    cur += 1;
                }
                continue;
            }
            if tok.starts_with('-') {
                cur += 1;
                continue;
            }
            break;
        }
        if !has_cpu_list {
            cur = cur.saturating_add(1);
        }
        Some(WrapperUnwrap::Advance(cur))
    }
}

pub(super) struct ChrtUnwrapper;

impl WrapperUnwrapper for ChrtUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "chrt" {
            return None;
        }
        let mut cur = idx + 1;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-p" | "--pid") {
                return None;
            }
            if matches!(
                tok,
                "-T" | "--sched-runtime" | "-P" | "--sched-period" | "-D" | "--sched-deadline"
            ) {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') {
                cur += if short_bundle_takes_next_arg(tok, &['T', 'P', 'D']) {
                    2
                } else {
                    1
                };
                continue;
            }
            break;
        }
        Some(WrapperUnwrap::Advance(cur.saturating_add(1)))
    }
}

pub(super) static DOAS_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["doas"],
    value_flags: &["-u", "-C"],
    short_value_flags: &['u', 'C'],
    skip_positional_count: 0,
};
pub(super) static PKEXEC_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["pkexec"],
    value_flags: &["--user"],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static XARGS_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["xargs"],
    value_flags: &[
        "-a",
        "--arg-file",
        "-d",
        "--delimiter",
        "-E",
        "-I",
        "-L",
        "-n",
        "--max-args",
        "-P",
        "--max-procs",
        "-s",
        "--max-chars",
        "--process-slot-var",
    ],
    short_value_flags: &['a', 'd', 'E', 'I', 'L', 'n', 'P', 's'],
    skip_positional_count: 0,
};
pub(super) static SETSID_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["setsid"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static IONICE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["ionice"],
    value_flags: &[
        "-c",
        "--class",
        "-n",
        "--classdata",
        "-p",
        "--pid",
        "-P",
        "--pgid",
        "-u",
        "--uid",
    ],
    short_value_flags: &['c', 'n', 'p', 'P', 'u'],
    skip_positional_count: 0,
};
pub(super) static STRACE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["strace"],
    value_flags: &[
        "-e",
        "-o",
        "--output",
        "-p",
        "--attach",
        "-P",
        "--trace-path",
        "-s",
        "--string-limit",
        "-S",
        "--sort-by",
        "-U",
        "--summary-columns",
        "-u",
        "--user",
        "-E",
        "--env",
        "-a",
        "--columns",
        "-b",
        "--detach-on",
        "-I",
        "--interruptible",
        "-O",
        "--syscall-times",
        "-X",
        "--const-printing-style",
        "--trace",
        "--signal",
        "--status",
        "--read",
        "--write",
        "--fault",
        "--inject",
        "--decode-fds",
        "--decode-pids",
        "--tips",
    ],
    short_value_flags: &[
        'e', 'o', 'p', 'P', 's', 'S', 'U', 'u', 'E', 'a', 'b', 'I', 'O', 'X',
    ],
    skip_positional_count: 0,
};
pub(super) static LTRACE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["ltrace"],
    value_flags: &[
        "-e",
        "-l",
        "--library",
        "-o",
        "--output",
        "-p",
        "-s",
        "-u",
        "-x",
        "-a",
        "-F",
        "--config",
        "-n",
        "--indent",
        "-D",
        "--debug",
        "-w",
        "--where",
    ],
    short_value_flags: &['e', 'l', 'o', 'p', 's', 'u', 'x', 'a', 'F', 'n', 'D', 'w'],
    skip_positional_count: 0,
};
pub(super) static BUILTIN_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["builtin"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static BUSYBOX_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["busybox"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
