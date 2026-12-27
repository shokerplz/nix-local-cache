//! Reads job logs: a range of lines, or live as a build appends to the file.
//!
//! A position in a log is a byte offset. `read_range` reports where the log
//! ended, and `follow` continues from there, so no line is lost or repeated.

use futures::Stream;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tracing::warn;

/// The most log bytes sent in one event.
const MAX_CHUNK: usize = 256 * 1024;

#[derive(Debug, Default)]
pub struct LogRange {
    pub lines: Vec<String>,
    pub total_lines: usize,
    pub from_line: usize,
    /// Where the log ended when it was read.
    pub end_offset: u64,
}

#[derive(Debug, PartialEq)]
pub enum LogEvent {
    /// Whole lines without the last newline, and the offset just after them.
    Lines { text: String, offset: u64 },
    /// The job is finished and everything has been sent.
    Done,
}

/// Decodes log bytes without the last newline. A carriage return becomes a
/// newline, because server-sent events cannot carry one.
fn decode(raw: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(raw)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

/// Reads `limit` lines starting at `from_line`, or the last `limit` lines if `tail`.
pub fn read_range(path: &Path, from_line: usize, limit: usize, tail: bool) -> io::Result<LogRange> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut kept = VecDeque::new();
    let mut total_lines = 0;
    let mut end_offset = 0;

    loop {
        let mut raw = Vec::new();
        let n = reader.read_until(b'\n', &mut raw)?;
        if n == 0 {
            break;
        }
        end_offset += n as u64;
        if tail {
            kept.push_back(raw);
            if kept.len() > limit {
                kept.pop_front();
            }
        } else if total_lines >= from_line && kept.len() < limit {
            kept.push_back(raw);
        }
        total_lines += 1;
    }

    Ok(LogRange {
        from_line: if tail {
            total_lines - kept.len()
        } else {
            from_line.min(total_lines)
        },
        lines: kept.iter().map(|raw| decode(raw)).collect(),
        total_lines,
        end_offset,
    })
}

/// Reads the whole lines at `pos`. `flush` also returns a last line that has no newline.
async fn read_lines(
    file: &mut tokio::fs::File,
    pos: u64,
    flush: bool,
) -> io::Result<Option<(String, u64)>> {
    file.seek(SeekFrom::Start(pos)).await?;
    let mut raw = Vec::new();
    file.take(MAX_CHUNK as u64).read_to_end(&mut raw).await?;

    let end = match raw.iter().rposition(|b| *b == b'\n') {
        Some(newline) => newline + 1,
        None if flush || raw.len() == MAX_CHUNK => raw.len(),
        None => 0,
    };
    Ok((end > 0).then(|| (decode(&raw[..end]), pos + end as u64)))
}

/// Streams what is added to the log after `from` (default: its current end)
/// until the job is finished.
pub fn follow(
    path: PathBuf,
    from: Option<u64>,
    poll: Duration,
    is_finished: impl Fn() -> bool,
) -> impl Stream<Item = LogEvent> {
    async_stream::stream! {
        let Ok(mut file) = tokio::fs::File::open(&path).await else {
            yield LogEvent::Done;
            return;
        };
        let mut pos = from;
        let mut interval = tokio::time::interval(poll);
        let mut finished = false;

        loop {
            interval.tick().await;
            // Read once more after the job finished: its last write can still be in flight.
            let was_finished = finished;
            finished = is_finished();
            let last_read = was_finished && finished;

            let len = match file.metadata().await {
                Ok(metadata) => metadata.len(),
                Err(e) => {
                    warn!("Failed to read log {}: {}", path.display(), e);
                    return;
                }
            };
            // A restarted job starts its log again from the top.
            let mut at = pos.map_or(len, |pos| if pos > len { 0 } else { pos });

            loop {
                match read_lines(&mut file, at, last_read).await {
                    Ok(Some((text, offset))) => {
                        at = offset;
                        yield LogEvent::Lines { text, offset };
                    }
                    Ok(None) => break,
                    Err(e) => {
                        warn!("Failed to read log {}: {}", path.display(), e);
                        return;
                    }
                }
            }
            pos = Some(at);

            if last_read {
                yield LogEvent::Done;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const POLL: Duration = Duration::from_millis(5);

    struct Log {
        file: tempfile::NamedTempFile,
        finished: Arc<AtomicBool>,
    }

    impl Log {
        fn new(content: &[u8]) -> Self {
            let mut log = Self {
                file: tempfile::NamedTempFile::new().unwrap(),
                finished: Arc::default(),
            };
            log.append(content);
            log
        }

        fn append(&mut self, content: &[u8]) {
            self.file.write_all(content).unwrap();
        }

        fn finish(&self) {
            self.finished.store(true, Ordering::SeqCst);
        }

        fn range(&self, from_line: usize, limit: usize, tail: bool) -> LogRange {
            read_range(self.file.path(), from_line, limit, tail).unwrap()
        }

        fn follow(&self, from: Option<u64>) -> impl Stream<Item = LogEvent> + Unpin {
            let finished = self.finished.clone();
            Box::pin(follow(
                self.file.path().to_path_buf(),
                from,
                POLL,
                move || finished.load(Ordering::SeqCst),
            ))
        }
    }

    fn lines(text: &str, offset: u64) -> Option<LogEvent> {
        Some(LogEvent::Lines {
            text: text.to_string(),
            offset,
        })
    }

    async fn next(stream: &mut (impl Stream<Item = LogEvent> + Unpin)) -> Option<LogEvent> {
        tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("no log event within 5 seconds")
    }

    async fn is_quiet(stream: &mut (impl Stream<Item = LogEvent> + Unpin)) -> bool {
        tokio::time::timeout(POLL * 10, stream.next())
            .await
            .is_err()
    }

    #[test]
    fn range_reads_tail_and_middle() {
        let log = Log::new(b"a\nb\nc\nd\n");

        let tail = log.range(0, 2, true);
        assert_eq!(tail.lines, ["c", "d"]);
        assert_eq!((tail.from_line, tail.total_lines), (2, 4));
        assert_eq!(tail.end_offset, 8);

        let middle = log.range(1, 2, false);
        assert_eq!(middle.lines, ["b", "c"]);
        assert_eq!((middle.from_line, middle.total_lines), (1, 4));

        let past_end = log.range(9, 2, false);
        assert!(past_end.lines.is_empty());
        assert_eq!(past_end.from_line, 4);
    }

    #[test]
    fn range_keeps_lines_with_invalid_utf8() {
        let log = Log::new(b"a\n\xff\nc\n");
        assert_eq!(log.range(0, 10, true).lines, ["a", "\u{fffd}", "c"]);
    }

    #[tokio::test]
    async fn follow_sends_only_what_comes_after_the_range() {
        let mut log = Log::new(b"old 1\nold 2\n");
        let end = log.range(0, 1, true).end_offset;
        // Written between loading the tail and opening the stream.
        log.append(b"new 1\n");

        let mut stream = log.follow(Some(end));
        assert_eq!(next(&mut stream).await, lines("new 1", 18));
        log.append(b"new 2\nnew 3\n");
        assert_eq!(next(&mut stream).await, lines("new 2\nnew 3", 30));
    }

    #[tokio::test]
    async fn follow_starts_at_the_end_without_a_position() {
        let mut log = Log::new(b"old\n");
        let mut stream = log.follow(None);
        assert!(is_quiet(&mut stream).await);
        log.append(b"new\n");
        assert_eq!(next(&mut stream).await, lines("new", 8));
    }

    #[tokio::test]
    async fn follow_waits_for_the_whole_line() {
        let mut log = Log::new("caf\u{e9}".as_bytes().split_last().unwrap().1);
        let mut stream = log.follow(Some(0));
        assert!(is_quiet(&mut stream).await);
        log.append(b"\xa9\n");
        assert_eq!(next(&mut stream).await, lines("caf\u{e9}", 6));
    }

    #[tokio::test]
    async fn follow_sends_the_last_lines_before_done() {
        let mut log = Log::new(b"");
        let mut stream = log.follow(Some(0));
        assert!(is_quiet(&mut stream).await);
        log.append(b"error: build failed\nno newline");
        log.finish();
        assert_eq!(next(&mut stream).await, lines("error: build failed", 20));
        assert_eq!(next(&mut stream).await, lines("no newline", 30));
        assert_eq!(next(&mut stream).await, Some(LogEvent::Done));
        assert_eq!(next(&mut stream).await, None);
    }

    #[tokio::test]
    async fn follow_sends_a_long_log_in_whole_lines() {
        let content = "0123456789abcde\n".repeat(MAX_CHUNK / 8);
        let log = Log::new(content.as_bytes());
        log.finish();
        let mut received = String::new();
        let mut stream = log.follow(Some(0));
        while let Some(LogEvent::Lines { text, .. }) = next(&mut stream).await {
            assert!(text.len() < MAX_CHUNK);
            received += &text;
            received += "\n";
        }
        assert!(received == content);
    }

    #[tokio::test]
    async fn follow_starts_over_when_the_log_was_cleared() {
        let log = Log::new(b"restarted\n");
        let mut stream = log.follow(Some(5000));
        assert_eq!(next(&mut stream).await, lines("restarted", 10));
    }

    #[tokio::test]
    async fn follow_ends_when_there_is_no_log() {
        let mut stream = Box::pin(follow("/nonexistent".into(), None, POLL, || false));
        assert_eq!(next(&mut stream).await, Some(LogEvent::Done));
    }
}
