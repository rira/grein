use std::borrow::Cow;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub mod providers;

#[cfg(test)]
mod tests;

pub trait LinkOpenerPort: Send + Sync {
    fn open_url(&self, url: &str) -> io::Result<()>;
}

impl<T: LinkOpenerPort + ?Sized> LinkOpenerPort for Arc<T> {
    fn open_url(&self, url: &str) -> io::Result<()> {
        (**self).open_url(url)
    }
}

impl<T: LinkOpenerPort + ?Sized> LinkOpenerPort for Box<T> {
    fn open_url(&self, url: &str) -> io::Result<()> {
        (**self).open_url(url)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopLinkOpener;

impl LinkOpenerPort for NoopLinkOpener {
    fn open_url(&self, url: &str) -> io::Result<()> {
        let _ = prepare_link_target(url)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedLinkTarget {
    Url(String),
    FilePath(PathBuf),
}

impl ValidatedLinkTarget {
    pub fn as_open_arg(&self) -> Cow<'_, str> {
        match self {
            Self::Url(url) => Cow::Borrowed(url.as_str()),
            Self::FilePath(path) => path.to_string_lossy(),
        }
    }
}

fn invalid_input(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

fn starts_with_ascii_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_file_path(raw_path: &str) -> io::Result<PathBuf> {
    let bytes = raw_path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            let Some(&hi) = bytes.get(idx + 1) else {
                return Err(invalid_input("truncated percent escape in file URL"));
            };
            let Some(&lo) = bytes.get(idx + 2) else {
                return Err(invalid_input("truncated percent escape in file URL"));
            };
            let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) else {
                return Err(invalid_input("invalid percent escape in file URL"));
            };
            let byte = (h << 4) | l;
            if byte < 0x20 || byte == 0x7f {
                return Err(invalid_input(
                    "file URL path contains decoded control character",
                ));
            }
            decoded.push(byte);
            idx += 3;
        } else {
            decoded.push(bytes[idx]);
            idx += 1;
        }
    }

    let utf8 = String::from_utf8(decoded)
        .map_err(|_| invalid_input("file URL path is not valid UTF-8"))?;
    if utf8.chars().any(char::is_control) {
        return Err(invalid_input("file URL path contains control character"));
    }
    if utf8.is_empty() || !utf8.starts_with('/') {
        return Err(invalid_input("file URL must resolve to an absolute local path"));
    }
    if utf8.starts_with("//") || utf8.starts_with("/\\") {
        return Err(invalid_input(
            "file URL UNC or network share path is rejected",
        ));
    }
    let decoded_bytes = utf8.as_bytes();
    if decoded_bytes.len() >= 3
        && decoded_bytes[0] == b'/'
        && decoded_bytes[1].is_ascii_alphabetic()
        && (decoded_bytes[2] == b'|'
            || (decoded_bytes[2] == b':' && decoded_bytes.get(3) != Some(&b'/')))
    {
        return Err(invalid_input("file URL contains invalid drive-letter path"));
    }
    Ok(PathBuf::from(utf8))
}

fn prepare_http_or_https(trimmed: &str, scheme: &str) -> io::Result<ValidatedLinkTarget> {
    let rest = &trimmed[scheme.len()..];
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return Err(invalid_input("HTTP(S) URL must not be empty or contain whitespace"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() {
        return Err(invalid_input("HTTP(S) URL missing host"));
    }
    Ok(ValidatedLinkTarget::Url(format!("{scheme}{rest}")))
}

fn prepare_mailto(trimmed: &str) -> io::Result<ValidatedLinkTarget> {
    let rest = &trimmed["mailto:".len()..];
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return Err(invalid_input("mailto URL must not be empty or contain whitespace"));
    }
    Ok(ValidatedLinkTarget::Url(format!("mailto:{rest}")))
}

fn prepare_file(trimmed: &str) -> io::Result<ValidatedLinkTarget> {
    let rest = &trimmed["file://".len()..];
    if rest.is_empty() {
        return Err(invalid_input("file URL missing path"));
    }
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let path_part = if without_fragment.starts_with('/') {
        without_fragment
    } else {
        let Some((host, _)) = without_fragment.split_once('/') else {
            return Err(invalid_input("file URL missing path"));
        };
        if !host.eq_ignore_ascii_case("localhost") {
            return Err(invalid_input("non-local file URL host is rejected"));
        }
        &without_fragment[host.len()..]
    };
    let path = percent_decode_file_path(path_part)?;
    Ok(ValidatedLinkTarget::FilePath(path))
}

pub fn prepare_link_target(raw: &str) -> io::Result<ValidatedLinkTarget> {
    if raw.chars().any(char::is_control) {
        return Err(invalid_input("link URL contains control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_input("link URL is empty"));
    }

    if starts_with_ascii_ignore_case(trimmed, "https://") {
        prepare_http_or_https(trimmed, "https://")
    } else if starts_with_ascii_ignore_case(trimmed, "http://") {
        prepare_http_or_https(trimmed, "http://")
    } else if starts_with_ascii_ignore_case(trimmed, "mailto:") {
        prepare_mailto(trimmed)
    } else if starts_with_ascii_ignore_case(trimmed, "file://") {
        prepare_file(trimmed)
    } else {
        Err(invalid_input("unsupported link URL scheme"))
    }
}
