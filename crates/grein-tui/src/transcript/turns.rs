use grein_core::model::AuthorRole;

pub(crate) const USER_PREFIX: &str = "# User: ";
pub(crate) const USER_EMPTY_MARKER: &str = "# User:";
pub(crate) const AGENT_HEADER: &str = "## Agent (agy)";
pub(crate) const ASSISTANT_HEADER: &str = "## Assistant";

pub(crate) fn strip_user_marker(line: &str) -> Option<&str> {
    line.strip_prefix(USER_PREFIX)
        .or_else(|| (line.trim() == USER_EMPTY_MARKER).then_some(""))
}

/// Structured view of the transcript: ordered (role, content) turns.
pub fn collect_turns(transcript: &str) -> Vec<(AuthorRole, String)> {
    let mut turns: Vec<(AuthorRole, String)> = Vec::new();
    let mut current: Option<(AuthorRole, String)> = None;
    let mut active_fence: Option<(char, usize)> = None;

    for line in transcript.lines() {
        if let Some((fc, fl)) = active_fence {
            if let Some((_, content)) = current.as_mut() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(line);
            }
            if crate::markdown::is_closing_fence_for(line.trim(), fc, fl) {
                active_fence = None;
            }
            continue;
        }

        if let Some(rest) = strip_user_marker(line) {
            if let Some((role, content)) = current.take() {
                turns.push((role, content.trim().to_string()));
            }
            current = Some((AuthorRole::User, rest.to_string()));
            if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(rest) {
                active_fence = Some((fc, fl));
            }
        } else if line == AGENT_HEADER || line == ASSISTANT_HEADER {
            if let Some((role, content)) = current.take() {
                turns.push((role, content.trim().to_string()));
            }
            current = Some((AuthorRole::Assistant, String::new()));
        } else if let Some((_, content)) = current.as_mut() {
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(line);
            if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(line) {
                active_fence = Some((fc, fl));
            }
        }
    }
    if let Some((role, content)) = current.take() {
        turns.push((role, content.trim().to_string()));
    }
    turns
}
