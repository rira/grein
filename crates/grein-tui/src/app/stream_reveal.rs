use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamStyle {
    #[default]
    Instant,
    Smooth,
    Retro,
}

impl StreamStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instant => "instant",
            Self::Smooth => "smooth",
            Self::Retro => "retro",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant",
            Self::Smooth => "Smooth",
            Self::Retro => "Retro",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "instant" => Some(Self::Instant),
            "smooth" => Some(Self::Smooth),
            "retro" => Some(Self::Retro),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Instant => Self::Smooth,
            Self::Smooth => Self::Retro,
            Self::Retro => Self::Instant,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamRevealQueue {
    pending: HashMap<String, String>,
}

impl StreamRevealQueue {
    pub fn push(&mut self, thread_id: &str, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.pending
            .entry(thread_id.to_string())
            .or_default()
            .push_str(delta);
    }

    pub fn drain_frame(&mut self, style: StreamStyle) -> Vec<(String, String)> {
        if style == StreamStyle::Instant {
            return self.flush_all();
        }
        let mut out = Vec::new();
        let mut empty_keys = Vec::new();
        for (thread_id, buf) in &mut self.pending {
            let chars_count = buf.chars().count();
            if chars_count == 0 {
                empty_keys.push(thread_id.clone());
                continue;
            }
            let take = match style {
                StreamStyle::Instant => chars_count,
                StreamStyle::Smooth => 4usize.saturating_add(chars_count / 6).min(chars_count),
                StreamStyle::Retro => if chars_count > 240 {
                    (chars_count / 24).max(2)
                } else {
                    2
                }
                .min(chars_count),
            };
            let split_byte = buf
                .char_indices()
                .nth(take)
                .map_or(buf.len(), |(idx, _)| idx);
            let chunk: String = buf.drain(..split_byte).collect();
            if !chunk.is_empty() {
                out.push((thread_id.clone(), chunk));
            }
            if buf.is_empty() {
                empty_keys.push(thread_id.clone());
            }
        }
        for key in empty_keys {
            self.pending.remove(&key);
        }
        out
    }

    pub fn flush_thread(&mut self, thread_id: &str) -> Option<String> {
        self.pending.remove(thread_id).filter(|s| !s.is_empty())
    }

    pub fn flush_all(&mut self) -> Vec<(String, String)> {
        self.pending
            .drain()
            .filter(|(_, s)| !s.is_empty())
            .collect()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.values().any(|s| !s.is_empty())
    }

    pub fn has_pending_for(&self, thread_id: &str) -> bool {
        self.pending.get(thread_id).is_some_and(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_style_round_trips_and_cycles() {
        assert_eq!(StreamStyle::default(), StreamStyle::Instant);
        assert_eq!(StreamStyle::Instant.next(), StreamStyle::Smooth);
        assert_eq!(StreamStyle::Smooth.next(), StreamStyle::Retro);
        assert_eq!(StreamStyle::Retro.next(), StreamStyle::Instant);

        for style in [
            StreamStyle::Instant,
            StreamStyle::Smooth,
            StreamStyle::Retro,
        ] {
            assert_eq!(StreamStyle::from_str_lossy(style.as_str()), Some(style));
            assert_eq!(
                StreamStyle::from_str_lossy(&format!("  {} ", style.label())),
                Some(style)
            );
        }
        assert_eq!(StreamStyle::from_str_lossy("unknown"), None);
    }

    #[test]
    fn instant_drains_all_immediately() {
        let mut q = StreamRevealQueue::default();
        q.push("t1", "");
        assert!(!q.has_pending());
        q.push("t1", "hello world");
        q.push("t2", "åäö🚀");
        assert!(q.has_pending());
        assert!(q.has_pending_for("t1"));

        let mut drained = q.drain_frame(StreamStyle::Instant);
        drained.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            drained,
            vec![
                ("t1".to_string(), "hello world".to_string()),
                ("t2".to_string(), "åäö🚀".to_string()),
            ]
        );
        assert!(!q.has_pending());
        assert!(!q.has_pending_for("t1"));
    }

    #[test]
    fn smooth_drains_adaptively_on_utf8_boundaries() {
        let mut q = StreamRevealQueue::default();
        let src = "åäö🚀åäö🚀åäö🚀";
        q.push("t1", src);

        let mut rebuilt = String::new();
        let first = q.drain_frame(StreamStyle::Smooth);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].1.chars().count(), 4 + 12 / 6);
        rebuilt.push_str(&first[0].1);

        while q.has_pending() {
            let step = q.drain_frame(StreamStyle::Smooth);
            assert_eq!(step.len(), 1);
            rebuilt.push_str(&step[0].1);
        }
        assert_eq!(rebuilt, src);
    }

    #[test]
    fn retro_drains_steady_and_accelerates_large_buffers() {
        let mut q = StreamRevealQueue::default();
        q.push("short", "åäö🚀x");

        let f1 = q.drain_frame(StreamStyle::Retro);
        assert_eq!(f1, vec![("short".to_string(), "åä".to_string())]);
        let f2 = q.drain_frame(StreamStyle::Retro);
        assert_eq!(f2, vec![("short".to_string(), "ö🚀".to_string())]);
        let f3 = q.drain_frame(StreamStyle::Retro);
        assert_eq!(f3, vec![("short".to_string(), "x".to_string())]);
        assert!(!q.has_pending());

        let big = "a".repeat(360);
        q.push("big", &big);
        let big_frame = q.drain_frame(StreamStyle::Retro);
        assert_eq!(big_frame[0].1.chars().count(), 360 / 24);
        assert!(q.has_pending_for("big"));
    }

    #[test]
    fn flush_thread_returns_remaining_losslessly() {
        let mut q = StreamRevealQueue::default();
        q.push("t1", "abcdef");
        q.push("t2", "xyz");

        let first = q.drain_frame(StreamStyle::Retro);
        let t1_first = first
            .iter()
            .find(|(id, _)| id == "t1")
            .map(|(_, s)| s.as_str())
            .unwrap();
        let rest = q.flush_thread("t1").unwrap();
        assert_eq!(format!("{t1_first}{rest}"), "abcdef");
        assert!(!q.has_pending_for("t1"));
        assert!(q.has_pending_for("t2"));
        assert_eq!(q.flush_thread("t1"), None);
    }
}
