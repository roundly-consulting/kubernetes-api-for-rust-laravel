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
                    state.buffer.extend_from_slice(&chunk);
                    while let Some(position) = state.buffer.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = state.buffer.drain(..=position).collect();
                        state
                            .ready
                            .push_back(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
                    }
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
}
