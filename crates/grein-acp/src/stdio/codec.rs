use std::collections::VecDeque;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::bytes::BytesMut;
use tokio_util::codec::Decoder;

pub(crate) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const SHRINK_BUF_CAPACITY: usize = 64 * 1024;
const OVERSIZED_HEAD_BYTES: usize = 4096;
const OVERSIZED_TAIL_BYTES: usize = 512;

#[derive(Default)]
pub(crate) struct LossyBoundedLineCodec {
    next_index: usize,
    discarding: bool,
    pending_head: Option<String>,
    rolling_tail: Vec<u8>,
    oversized_events: VecDeque<(String, String)>,
}

impl LossyBoundedLineCodec {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn take_oversized_event(&mut self) -> Option<(String, String)> {
        self.oversized_events.pop_front()
    }

    fn shrink_oversized_bytes(buf: &mut BytesMut) {
        if buf.capacity() > SHRINK_BUF_CAPACITY && buf.len() <= SHRINK_BUF_CAPACITY {
            let mut next = BytesMut::with_capacity(SHRINK_BUF_CAPACITY);
            next.extend_from_slice(buf);
            *buf = next;
        }
    }

    fn decode_frame(frame: &[u8]) -> String {
        String::from_utf8_lossy(frame)
            .trim_end_matches(['\r', '\n'])
            .to_string()
    }

    fn append_rolling_tail(tail: &mut Vec<u8>, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() >= OVERSIZED_TAIL_BYTES {
            tail.clear();
            tail.extend_from_slice(&bytes[bytes.len() - OVERSIZED_TAIL_BYTES..]);
            return;
        }
        let overflow = (tail.len() + bytes.len()).saturating_sub(OVERSIZED_TAIL_BYTES);
        if overflow > 0 {
            tail.drain(..overflow);
        }
        tail.extend_from_slice(bytes);
    }

    fn finish_discarded_frame(&mut self) {
        let head = self.pending_head.take().unwrap_or_default();
        let tail = Self::decode_frame(&self.rolling_tail);
        self.rolling_tail.clear();
        self.discarding = false;
        self.next_index = 0;
        self.oversized_events.push_back((head, tail));
    }
}

impl Decoder for LossyBoundedLineCodec {
    type Item = String;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        loop {
            if self.discarding {
                if let Some(pos) = src.iter().position(|&b| b == b'\n') {
                    let frame_end = src.split_to(pos + 1);
                    Self::append_rolling_tail(&mut self.rolling_tail, &frame_end);
                    drop(frame_end);
                    self.finish_discarded_frame();
                    Self::shrink_oversized_bytes(src);
                    continue;
                }
                Self::append_rolling_tail(&mut self.rolling_tail, src);
                src.clear();
                self.next_index = 0;
                Self::shrink_oversized_bytes(src);
                return Ok(None);
            }

            if let Some(rel_pos) = src[self.next_index..].iter().position(|&b| b == b'\n') {
                let segment_len = self.next_index + rel_pos + 1;
                if segment_len > MAX_FRAME_BYTES {
                    tracing::warn!(
                        "dropping oversized stdio frame exceeding {MAX_FRAME_BYTES} bytes"
                    );
                    let head = Self::decode_frame(&src[..segment_len.min(OVERSIZED_HEAD_BYTES)]);
                    let tail_start = segment_len.saturating_sub(OVERSIZED_TAIL_BYTES);
                    let tail = Self::decode_frame(&src[tail_start..segment_len]);
                    self.oversized_events.push_back((head, tail));
                    let _ = src.split_to(segment_len);
                    self.next_index = 0;
                    Self::shrink_oversized_bytes(src);
                    return Ok(None);
                }
                let frame = src.split_to(segment_len);
                self.next_index = 0;
                let line = Self::decode_frame(&frame);
                drop(frame);
                Self::shrink_oversized_bytes(src);
                return Ok(Some(line));
            }

            if src.len() > MAX_FRAME_BYTES {
                tracing::warn!("dropping oversized stdio frame exceeding {MAX_FRAME_BYTES} bytes");
                let head = Self::decode_frame(&src[..src.len().min(OVERSIZED_HEAD_BYTES)]);
                self.pending_head = Some(head);
                self.rolling_tail.clear();
                Self::append_rolling_tail(&mut self.rolling_tail, src);
                self.discarding = true;
                self.next_index = 0;
                src.clear();
                Self::shrink_oversized_bytes(src);
                return Ok(None);
            }

            self.next_index = src.len();
            return Ok(None);
        }
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if let Some(line) = self.decode(src)? {
            return Ok(Some(line));
        }
        if self.discarding {
            Self::append_rolling_tail(&mut self.rolling_tail, src);
            self.finish_discarded_frame();
            src.clear();
            Self::shrink_oversized_bytes(src);
            return Ok(None);
        }
        if src.is_empty() {
            self.next_index = 0;
            src.clear();
            Self::shrink_oversized_bytes(src);
            return Ok(None);
        }
        let frame = src.split();
        self.next_index = 0;
        let line = Self::decode_frame(&frame);
        drop(frame);
        Self::shrink_oversized_bytes(src);
        Ok(Some(line))
    }
}

pub(crate) enum ReadLineEvent {
    Line(String),
    OversizedFrame { head: String, tail: String },
}

pub(crate) struct LossyLineReader<R> {
    reader: R,
    pub(crate) buf: BytesMut,
    codec: LossyBoundedLineCodec,
    pending_line: Option<String>,
    eof: bool,
}

impl<R: AsyncRead + Unpin> LossyLineReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            buf: BytesMut::with_capacity(8 * 1024),
            codec: LossyBoundedLineCodec::new(),
            pending_line: None,
            eof: false,
        }
    }

    pub(crate) async fn next_event(&mut self) -> Option<ReadLineEvent> {
        loop {
            if let Some((head, tail)) = self.codec.take_oversized_event() {
                return Some(ReadLineEvent::OversizedFrame { head, tail });
            }
            if let Some(line) = self.pending_line.take() {
                return Some(ReadLineEvent::Line(line));
            }
            if self.eof {
                let res = match self.codec.decode_eof(&mut self.buf) {
                    Ok(Some(line)) => {
                        if let Some((head, tail)) = self.codec.take_oversized_event() {
                            self.pending_line = Some(line);
                            Some(ReadLineEvent::OversizedFrame { head, tail })
                        } else {
                            Some(ReadLineEvent::Line(line))
                        }
                    }
                    Ok(None) => self
                        .codec
                        .take_oversized_event()
                        .map(|(head, tail)| ReadLineEvent::OversizedFrame { head, tail }),
                    Err(err) => {
                        tracing::debug!("stdio line codec eof error: {err}");
                        None
                    }
                };
                return res;
            }
            match self.codec.decode(&mut self.buf) {
                Ok(Some(line)) => {
                    if let Some((head, tail)) = self.codec.take_oversized_event() {
                        self.pending_line = Some(line);
                        return Some(ReadLineEvent::OversizedFrame { head, tail });
                    }
                    return Some(ReadLineEvent::Line(line));
                }
                Ok(None) => {
                    if let Some((head, tail)) = self.codec.take_oversized_event() {
                        return Some(ReadLineEvent::OversizedFrame { head, tail });
                    }
                }
                Err(err) => {
                    tracing::debug!("stdio line codec decode error: {err}");
                    return None;
                }
            }
            match self.reader.read_buf(&mut self.buf).await {
                Ok(0) => self.eof = true,
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!("stdio reader I/O error: {err}");
                    return None;
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn next_line(&mut self) -> Option<String> {
        loop {
            match self.next_event().await? {
                ReadLineEvent::Line(line) => return Some(line),
                ReadLineEvent::OversizedFrame { .. } => continue,
            }
        }
    }
}
