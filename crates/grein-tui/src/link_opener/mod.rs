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

fn prepare_http_or_https(trimmed: &str, scheme: &str) -> io::Result<ValidatedLinkTarget> {
    let rest = &trimmed[scheme.len()..];
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return Err(invalid_input(
            "HTTP(S) URL must not be empty or contain whitespace",
        ));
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
        return Err(invalid_input(
            "mailto URL must not be empty or contain whitespace",
        ));
    }
    Ok(ValidatedLinkTarget::Url(format!("mailto:{rest}")))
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
        Err(invalid_input(
            "file:// links are disabled by default for security",
        ))
    } else {
        Err(invalid_input("unsupported link URL scheme"))
    }
}
