//! Body chunks to lines (the PHP twin's `StreamLines`): complete `\n`-terminated lines, a
//! trailing partial line only when asked, every line bounded.

use std::collections::VecDeque;

use futures_util::{Stream, StreamExt, stream};

use super::Chunks;
use crate::KubernetesError;

/// The longest line a watch or log stream may send (16 MiB).
pub(crate) const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

struct State {
    chunks: Chunks,
    buffer: Vec<u8>,
    ready: VecDeque<String>,
    done: bool,
    with_trailing: bool,
}

/// The lines of `chunks`. A line longer than [`MAX_LINE_BYTES`] ends the stream with an error.
pub(crate) fn lines(chunks: Chunks, with_trailing: bool) -> impl Stream<Item = Result<String, KubernetesError>> + Send {
    let state = State {
        chunks,
        buffer: Vec::new(),
        ready: VecDeque::new(),
        done: false,
        with_trailing,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(line) = state.ready.pop_front() {
                return Some((Ok(line), state));
            }
            if state.done {
                return None;
            }
            match state.chunks.next().await {
                Some(Ok(chunk)) => {
                    // Only the new bytes are searched, and the buffer is drained once per
                    // chunk: linear however many lines a chunk holds.
                    let searched = state.buffer.len();
                    state.buffer.extend_from_slice(&chunk);
                    let mut start = 0;
                    for (offset, _) in chunk.iter().enumerate().filter(|(_, byte)| **byte == b'\n') {
                        let end = searched + offset;
                        state
                            .ready
                            .push_back(String::from_utf8_lossy(&state.buffer[start..end]).into_owned());
                        start = end + 1;
                    }
                    state.buffer.drain(..start);
                    if state.buffer.len() > MAX_LINE_BYTES {
                        state.done = true;
                        state.ready.clear();
                        return Some((Err(KubernetesError::TooLarge { limit: MAX_LINE_BYTES }), state));
                    }
                }
                Some(Err(error)) => {
                    state.done = true;
                    return Some((Err(error), state));
                }
                None => {
                    state.done = true;
                    if state.with_trailing && !state.buffer.is_empty() {
                        let rest = std::mem::take(&mut state.buffer);
                        state.ready.push_back(String::from_utf8_lossy(&rest).into_owned());
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    fn chunks(parts: &[&'static str]) -> Chunks {
        Box::pin(stream::iter(
            parts
                .iter()
                .map(|part| Ok(Bytes::from_static(part.as_bytes())))
                .collect::<Vec<_>>(),
        ))
    }

    #[tokio::test]
    async fn it_splits_across_chunks() {
        let all: Vec<String> = lines(chunks(&["a\nb", "c\r\n", "partial"]), true)
            .map(|line| line.unwrap())
            .collect()
            .await;
        assert_eq!(all, vec!["a", "bc\r", "partial"]);
        let without: Vec<String> = lines(chunks(&["a\n", "partial"]), false)
            .map(|line| line.unwrap())
            .collect()
            .await;
        assert_eq!(without, vec!["a"]);
    }

    #[tokio::test]
    async fn a_chunk_of_many_lines_splits_in_linear_time() {
        let started = std::time::Instant::now();
        let blank: &'static str = Box::leak("\n".repeat(400_000).into_boxed_str());
        assert_eq!(lines(chunks(&[blank]), false).count().await, 400_000);
        // A long line arriving in small chunks is not rescanned from its start every time.
        let pieces: Vec<&'static str> = std::iter::repeat_n("x".repeat(8 * 1024), 1024)
            .map(|piece| &*Box::leak(piece.into_boxed_str()))
            .chain(["\n"])
            .collect();
        let long: Vec<String> = lines(chunks(&pieces), false).map(|line| line.unwrap()).collect().await;
        assert_eq!(long[0].len(), 8 * 1024 * 1024);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
