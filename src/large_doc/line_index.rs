//! Background line index for a paged read-only document.
//!
//! One scan records the number of line breaks before every page boundary, so
//! the pager can number any page without a historical recount and Go to Line
//! can resolve a line to a byte offset with one bounded read. A line break is
//! `\n`, `\r` or `\r\n`, counted once at its first byte, matching the pager.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use enzui_core::paged_text::{PagedTextSource, PagedTextSourceError};

// One table entry per pager page; equal to the paging policy's chunk size.
pub(crate) const INDEX_PAGE_BYTES: u64 = 64 * 1024;

// Bytes read per scan step; a cancellation is observed between steps.
pub(crate) const SCAN_BLOCK_BYTES: usize = 1 << 20;

#[derive(Debug, Default)]
struct Table {
    // Line breaks strictly before page `i`'s first byte.
    page_breaks: Vec<u64>,
    // Set once every byte has been counted.
    complete: Option<Totals>,
    failure: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Totals {
    pub breaks: u64,
    // Lines a reader sees: a final line without a terminator still counts.
    pub lines: u64,
}

// Progress the view reports while the scan runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum IndexStatus {
    Indexing { fraction: f32 },
    Complete(Totals),
    Failed,
}

// Where a requested line can be read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineLookup {
    // Scan forward from `byte`, which follows `breaks_before` breaks, until
    // `breaks_needed` breaks have passed.
    Scan {
        byte: u64,
        breaks_before: u64,
        breaks_needed: u64,
    },
    // The index has not reached the line yet.
    NotYetIndexed,
}

pub(crate) struct LineIndex {
    source: Arc<dyn PagedTextSource>,
    len: u64,
    cancel: AtomicBool,
    scanned: AtomicU64,
    table: Mutex<Table>,
}

impl std::fmt::Debug for LineIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineIndex")
            .field("len", &self.len)
            .field("scanned", &self.scanned.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl LineIndex {
    pub(crate) fn new(source: Arc<dyn PagedTextSource>, len: u64) -> Self {
        Self {
            source,
            len,
            cancel: AtomicBool::new(false),
            scanned: AtomicU64::new(0),
            table: Mutex::new(Table::default()),
        }
    }

    // Recovering is sound: every writer leaves the table consistent between
    // statements, and a poisoned scan only loses later entries.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub(crate) fn status(&self) -> IndexStatus {
        let table = self.table();
        if let Some(totals) = table.complete {
            return IndexStatus::Complete(totals);
        }
        if table.failure.is_some() {
            return IndexStatus::Failed;
        }
        let scanned = self.scanned.load(Ordering::Acquire);
        IndexStatus::Indexing {
            fraction: if self.len == 0 {
                1.0
            } else {
                (scanned as f64 / self.len as f64) as f32
            },
        }
    }

    pub(crate) fn totals(&self) -> Option<Totals> {
        self.table().complete
    }

    // One-based number of the line that starts page `offset / INDEX_PAGE_BYTES`,
    // in the pager's numbering; `None` for offsets that are not page starts.
    pub(crate) fn page_line_number(&self, offset: u64) -> Option<u64> {
        if offset % INDEX_PAGE_BYTES != 0 {
            return None;
        }
        let page = usize::try_from(offset / INDEX_PAGE_BYTES).ok()?;
        self.table()
            .page_breaks
            .get(page)
            .map(|breaks| breaks.saturating_add(1))
    }

    pub(crate) fn fail(&self, diagnostic: &str) {
        self.table().failure = Some(diagnostic.to_owned());
    }

    // Count every line break, publishing one table entry per page.
    pub(crate) fn run(&self) {
        if let Err(error) = self.scan() {
            self.table().failure = Some(error.diagnostic().to_owned());
        }
    }

    fn scan(&self) -> Result<(), PagedTextSourceError> {
        let mut breaks = 0_u64;
        let mut previous_cr = false;
        let mut offset = 0_u64;
        while offset < self.len {
            if self.is_cancelled() {
                return Ok(());
            }
            let block = self.source.read_at(offset, SCAN_BLOCK_BYTES)?;
            let expected = usize::try_from(self.len - offset)
                .unwrap_or(usize::MAX)
                .min(SCAN_BLOCK_BYTES);
            // Page entries stay aligned only while every block is complete.
            if block.len() != expected {
                return Err(PagedTextSourceError::unreadable(
                    "line index read ended before the source length",
                ));
            }
            let mut entries = Vec::with_capacity(block.len().div_ceil(INDEX_PAGE_BYTES as usize));
            for page in block.chunks(INDEX_PAGE_BYTES as usize) {
                entries.push(breaks);
                let (count, ends_cr) = count_breaks(page, previous_cr);
                breaks += count;
                previous_cr = ends_cr;
            }
            offset += block.len() as u64;
            self.table().page_breaks.extend(entries);
            self.scanned.store(offset, Ordering::Release);
        }
        let ends_with_break = if self.len == 0 {
            false
        } else {
            matches!(
                self.source.read_at(self.len - 1, 1)?.first(),
                Some(b'\n' | b'\r')
            )
        };
        let lines = if ends_with_break || self.len == 0 {
            breaks.max(1)
        } else {
            breaks + 1
        };
        self.table().complete = Some(Totals { breaks, lines });
        Ok(())
    }

    // Resolve the start of one-based `line`, clamped to the document.
    pub(crate) fn lookup(&self, line: u64) -> LineLookup {
        let table = self.table();
        let line = match table.complete {
            Some(totals) => line.clamp(1, totals.lines),
            None => line.max(1),
        };
        let needed = line - 1;
        if needed == 0 {
            return LineLookup::Scan {
                byte: 0,
                breaks_before: 0,
                breaks_needed: 0,
            };
        }
        // The page holding break `needed` is the last one starting before it.
        let after = table.page_breaks.partition_point(|&b| b < needed);
        let reached = after < table.page_breaks.len() || table.complete.is_some();
        if !reached || after == 0 {
            return LineLookup::NotYetIndexed;
        }
        let page = after - 1;
        LineLookup::Scan {
            byte: page as u64 * INDEX_PAGE_BYTES,
            breaks_before: table.page_breaks[page],
            breaks_needed: needed,
        }
    }
}

// Count line breaks in `bytes`; `previous_cr` says whether the byte before
// them was `\r`, so a `\n` completing a split `\r\n` is not counted twice.
pub(crate) fn count_breaks(bytes: &[u8], previous_cr: bool) -> (u64, bool) {
    let carriage = bytes.iter().filter(|&&b| b == b'\r').count();
    let feeds = bytes.iter().filter(|&&b| b == b'\n').count();
    let mut pairs = if carriage == 0 {
        0
    } else {
        bytes.windows(2).filter(|pair| pair == b"\r\n").count()
    };
    if previous_cr && bytes.first() == Some(&b'\n') {
        pairs += 1;
    }
    (
        (carriage + feeds - pairs) as u64,
        bytes.last().map_or(previous_cr, |&b| b == b'\r'),
    )
}

// The byte where line `breaks_needed + 1` starts, scanning from `byte`.
//
// # Errors
// A source read failure, or a source shorter than the lookup promised.
pub(crate) fn resolve_line_start(
    source: &dyn PagedTextSource,
    lookup: LineLookup,
) -> Result<Option<u64>, PagedTextSourceError> {
    let LineLookup::Scan {
        byte,
        breaks_before,
        breaks_needed,
    } = lookup
    else {
        return Ok(None);
    };
    if breaks_needed <= breaks_before {
        return Ok(Some(byte));
    }
    let len = source.len()?;
    // The preceding byte decides whether a leading `\n` ends a `\r\n` that the
    // index already counted.
    let mut previous_cr = byte > 0 && source.read_at(byte - 1, 1)?.first() == Some(&b'\r');
    let mut count = breaks_before;
    let mut offset = byte;
    let mut pending_cr_end: Option<u64> = None;
    while offset < len {
        let block = source.read_at(offset, SCAN_BLOCK_BYTES)?;
        if block.is_empty() {
            break;
        }
        for (index, &b) in block.iter().enumerate() {
            let at = offset + index as u64;
            if let Some(end) = pending_cr_end.take() {
                return Ok(Some(if b == b'\n' { at + 1 } else { end }));
            }
            let is_break = b == b'\r' || (b == b'\n' && !previous_cr);
            previous_cr = b == b'\r';
            if is_break {
                count += 1;
                if count == breaks_needed {
                    if b == b'\r' {
                        pending_cr_end = Some(at + 1);
                    } else {
                        return Ok(Some(at + 1));
                    }
                }
            }
        }
        offset += block.len() as u64;
    }
    Ok(pending_cr_end.or(Some(len)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzui_core::paged_text::MemoryPagedTextSource;

    fn indexed(bytes: &[u8]) -> (Arc<dyn PagedTextSource>, LineIndex) {
        let source: Arc<dyn PagedTextSource> = Arc::new(MemoryPagedTextSource::new(bytes.to_vec()));
        let index = LineIndex::new(Arc::clone(&source), bytes.len() as u64);
        index.run();
        (source, index)
    }

    fn goto(source: &Arc<dyn PagedTextSource>, index: &LineIndex, line: u64) -> u64 {
        resolve_line_start(source.as_ref(), index.lookup(line))
            .expect("memory source reads")
            .expect("complete index resolves every line")
    }

    // Starts of every line by a naive scan over the same break definition.
    fn naive_line_starts(bytes: &[u8]) -> Vec<u64> {
        let mut starts = vec![0];
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    i += 2;
                    starts.push(i as u64);
                }
                b'\r' | b'\n' => {
                    i += 1;
                    starts.push(i as u64);
                }
                _ => i += 1,
            }
        }
        if starts.last() == Some(&(bytes.len() as u64)) && starts.len() > 1 {
            starts.pop();
        }
        starts
    }

    #[test]
    fn index_pages_are_the_pager_pages() {
        assert_eq!(
            super::super::policy().read_chunk_size as u64,
            INDEX_PAGE_BYTES,
            "page line numbers are published per pager page"
        );
    }

    #[test]
    fn counts_lf_crlf_and_lone_cr_once_each() {
        let (_, index) = indexed(b"a\nb\r\nc\rd");
        assert_eq!(
            index.totals(),
            Some(Totals {
                breaks: 3,
                lines: 4
            }),
            "a final line without a terminator is still a line"
        );
        let (_, index) = indexed(b"a\nb\n");
        assert_eq!(
            index.totals().map(|t| t.lines),
            Some(2),
            "a trailing newline does not add an empty line"
        );
        let (_, index) = indexed(b"");
        assert_eq!(index.totals().map(|t| t.lines), Some(1), "empty file");
    }

    #[test]
    fn crlf_split_across_a_page_boundary_counts_once() {
        let mut bytes = vec![b'x'; INDEX_PAGE_BYTES as usize - 1];
        bytes.extend_from_slice(b"\r\nnext\n");
        let (source, index) = indexed(&bytes);
        assert_eq!(index.totals().map(|t| t.breaks), Some(2), "one CRLF, one LF");
        assert_eq!(
            index.page_line_number(INDEX_PAGE_BYTES),
            Some(2),
            "the CR before the boundary ends line 1"
        );
        assert_eq!(goto(&source, &index, 2), INDEX_PAGE_BYTES + 1, "after the LF");
    }

    #[test]
    fn page_numbers_and_goto_match_a_naive_scan() {
        // Mixed endings, a 200 KiB line spanning several pages and no final
        // terminator.
        let mut bytes = Vec::new();
        for i in 0..20_000_u32 {
            bytes.extend_from_slice(format!("line {i}").as_bytes());
            bytes.extend_from_slice(match i % 3 {
                0 => b"\n".as_slice(),
                1 => b"\r\n",
                _ => b"\r",
            });
            if i == 7_000 {
                bytes.extend(std::iter::repeat_n(b'w', 200 * 1024));
                bytes.push(b'\n');
            }
        }
        bytes.extend_from_slice(b"tail");
        let starts = naive_line_starts(&bytes);
        let (source, index) = indexed(&bytes);
        assert_eq!(
            index.totals().map(|t| t.lines),
            Some(starts.len() as u64),
            "line count"
        );
        for line in [1_u64, 2, 3, 6_999, 7_001, 7_002, 7_003, 15_000, 20_001, 20_002] {
            assert_eq!(
                goto(&source, &index, line),
                starts[line as usize - 1],
                "start of line {line}"
            );
        }
        assert_eq!(
            goto(&source, &index, 10_000_000),
            *starts.last().expect("lines"),
            "past the end clamps to the last line"
        );
        for page in 0..(bytes.len() as u64).div_ceil(INDEX_PAGE_BYTES) {
            let offset = page * INDEX_PAGE_BYTES;
            let expected = starts.partition_point(|&s| s <= offset) as u64;
            let in_crlf = offset > 0
                && bytes[offset as usize - 1] == b'\r'
                && bytes[offset as usize] == b'\n';
            let expected = if in_crlf { expected + 1 } else { expected };
            assert_eq!(
                index.page_line_number(offset),
                Some(expected),
                "line number at page {page}"
            );
        }
    }

    #[test]
    fn lookup_waits_for_lines_beyond_the_indexed_prefix() {
        let bytes = b"one\ntwo\nthree\n".repeat(20_000);
        let source: Arc<dyn PagedTextSource> = Arc::new(MemoryPagedTextSource::new(bytes.clone()));
        let index = LineIndex::new(Arc::clone(&source), bytes.len() as u64);
        assert_eq!(index.lookup(5), LineLookup::NotYetIndexed, "nothing indexed");
        assert_eq!(
            resolve_line_start(source.as_ref(), index.lookup(1)).expect("reads"),
            Some(0),
            "line 1 needs no index"
        );
        index.cancel();
        index.run();
        assert!(
            matches!(index.status(), IndexStatus::Indexing { .. }),
            "a cancelled scan never completes"
        );
    }
}
