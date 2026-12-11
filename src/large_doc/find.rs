//! Streaming Find over a paged read-only document.
//!
//! The scan reads bounded windows from the document's source on its own
//! thread and never holds more than one window plus the retained match
//! offsets. Each window overlaps the next by the longest possible match, and a
//! match is owned by the window it starts in, so every match is counted once.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use enzui_core::paged_text::PagedTextSource;
use regex::bytes::{Regex, RegexBuilder};

use crate::search::SearchOptions;

// Bytes owned by one scan step; a cancellation is observed between steps.
pub(crate) const FIND_WINDOW_BYTES: usize = 1 << 20;

// Matches kept for navigation and highlighting; the count stays exact past it.
pub(crate) const MAX_RETAINED_LARGE_MATCHES: usize = 100_000;

// Upper bound on one regular-expression match; longer matches are cut at it.
pub(crate) const REGEX_MATCH_REACH: usize = 64 * 1024;

// Context before a window, so `\b` and `^` see the preceding character.
const LOOK_BEHIND_BYTES: u64 = 4;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FindProgress {
    pub matches: Vec<Range<u64>>,
    pub total: u64,
    pub scanned: u64,
    pub done: bool,
    pub error: Option<String>,
}

pub(crate) struct LargeFind {
    pub query: String,
    pub options: SearchOptions,
    cancel: AtomicBool,
    progress: Mutex<FindProgress>,
}

impl std::fmt::Debug for LargeFind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LargeFind")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl LargeFind {
    pub(crate) fn new(query: String, options: SearchOptions) -> Self {
        Self {
            query,
            options,
            cancel: AtomicBool::new(false),
            progress: Mutex::new(FindProgress::default()),
        }
    }

    // Recovering is sound: the scan publishes whole windows under the lock.
    pub(crate) fn progress(&self) -> MutexGuard<'_, FindProgress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    // Scan `source` from start to end, publishing matches after every window.
    pub(crate) fn run(&self, source: &dyn PagedTextSource) {
        if let Err(error) = self.scan(source) {
            let mut progress = self.progress();
            progress.error = Some(error);
            progress.done = true;
        }
    }

    fn scan(&self, source: &dyn PagedTextSource) -> Result<(), String> {
        if self.query.is_empty() {
            self.progress().done = true;
            return Ok(());
        }
        let regex = compile(&self.query, self.options)?;
        let reach = if self.options.regex {
            REGEX_MATCH_REACH
        } else {
            // A case-folded match can be longer than the query.
            self.query.len().saturating_mul(4).saturating_add(4)
        };
        let len = source.len().map_err(|error| error.user_summary())?;
        let mut owned_start = 0_u64;
        let mut resume_at = 0_u64;
        let mut remaining = MAX_RETAINED_LARGE_MATCHES;
        while owned_start < len {
            if self.is_cancelled() {
                return Ok(());
            }
            let owned_end = owned_start
                .saturating_add(FIND_WINDOW_BYTES as u64)
                .min(len);
            let window_start = owned_start.saturating_sub(LOOK_BEHIND_BYTES);
            let window_end = owned_end.saturating_add(reach as u64).min(len);
            let window = source
                .read_at(window_start, (window_end - window_start) as usize)
                .map_err(|error| error.user_summary())?;
            let mut window_total = 0_u64;
            let mut found = Vec::new();
            let mut at = (resume_at.max(owned_start) - window_start) as usize;
            while at <= window.len() {
                let Some(hit) = regex.find_at(&window, at) else {
                    break;
                };
                let start = window_start + hit.start() as u64;
                if start >= owned_end {
                    break;
                }
                if hit.is_empty() {
                    at = hit.end() + 1;
                    continue;
                }
                let end = window_start + hit.end() as u64;
                window_total += 1;
                if found.len() < remaining {
                    found.push(start..end);
                }
                resume_at = end;
                at = hit.end();
            }
            let mut progress = self.progress();
            progress.total += window_total;
            let room = MAX_RETAINED_LARGE_MATCHES.saturating_sub(progress.matches.len());
            progress.matches.extend(found.into_iter().take(room));
            remaining = MAX_RETAINED_LARGE_MATCHES - progress.matches.len();
            progress.scanned = owned_end;
            drop(progress);
            owned_start = owned_end;
        }
        self.progress().done = true;
        Ok(())
    }
}

fn compile(query: &str, options: SearchOptions) -> Result<Regex, String> {
    let pattern = crate::search::search_pattern(query, options)?;
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .multi_line(true)
        .build()
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(_) => {
                enzui_core::localization::text("text-search-c058b554cf")
            }
            _ => enzui_core::localization::text("text-search-6111038a9e"),
        })
}

// Index of the first retained match that starts at or after `byte`.
#[must_use]
pub(crate) fn first_at_or_after(matches: &[Range<u64>], byte: u64) -> usize {
    matches.partition_point(|m| m.start < byte)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use super::*;
    use enzui_core::paged_text::MemoryPagedTextSource;

    fn scan(bytes: &[u8], query: &str, options: SearchOptions) -> FindProgress {
        let source = MemoryPagedTextSource::new(bytes.to_vec());
        let find = LargeFind::new(query.to_owned(), options);
        find.run(&source);
        let progress = find.progress().clone();
        assert!(progress.done, "the scan finishes");
        progress
    }

    fn naive(haystack: &str, needle: &str) -> Vec<Range<u64>> {
        haystack
            .match_indices(needle)
            .map(|(at, m)| at as u64..(at + m.len()) as u64)
            .collect()
    }

    #[test]
    fn finds_matches_that_straddle_window_boundaries_exactly_once() {
        let mut text = String::new();
        let mut boundary = FIND_WINDOW_BYTES;
        while boundary < 5 * FIND_WINDOW_BYTES {
            text.push_str(&"x".repeat(boundary - text.len() - 3));
            text.push_str("needle");
            boundary += FIND_WINDOW_BYTES;
        }
        text.push_str("needle at the end");
        let progress = scan(text.as_bytes(), "needle", SearchOptions::default());
        let expected = naive(&text, "needle");
        assert_eq!(expected.len(), 5, "fixture places four straddling matches");
        assert_eq!(progress.matches, expected, "offsets");
        assert_eq!(progress.total, 5, "exact count");
    }

    #[test]
    fn case_options_match_the_editor_find() {
        let text = "Error error ERROR\nérror ÉRROR".repeat(3);
        let insensitive = scan(text.as_bytes(), "error", SearchOptions::default());
        assert_eq!(insensitive.total, 9, "ASCII case folds by default");
        let sensitive = scan(
            text.as_bytes(),
            "error",
            SearchOptions {
                case_sensitive: true,
                ..SearchOptions::default()
            },
        );
        assert_eq!(sensitive.total, 3, "Match case keeps only exact spelling");
        let accented = scan(text.as_bytes(), "érror", SearchOptions::default());
        assert_eq!(accented.total, 6, "Unicode case folds too");
        let whole = scan(
            b"cat concat cat. cats cat",
            "cat",
            SearchOptions {
                whole_word: true,
                ..SearchOptions::default()
            },
        );
        assert_eq!(whole.total, 3, "whole word");
    }

    #[test]
    fn count_stays_exact_past_the_retained_prefix() {
        let text = "ab".repeat(MAX_RETAINED_LARGE_MATCHES + 7);
        let progress = scan(text.as_bytes(), "a", SearchOptions::default());
        assert_eq!(
            progress.total,
            (MAX_RETAINED_LARGE_MATCHES + 7) as u64,
            "count"
        );
        assert_eq!(
            progress.matches.len(),
            MAX_RETAINED_LARGE_MATCHES,
            "retained matches are bounded"
        );
    }

    #[test]
    fn retained_prefix_and_count_survive_saturation_between_windows() {
        let first = MAX_RETAINED_LARGE_MATCHES - 2;
        let mut bytes = vec![b'x'; first];
        bytes.resize(FIND_WINDOW_BYTES, b'.');
        bytes.extend_from_slice(b"x.xx");
        bytes.resize(2 * FIND_WINDOW_BYTES, b'.');
        bytes.extend_from_slice(b"xx");
        let progress = scan(&bytes, "x", SearchOptions::default());
        let mut expected: Vec<_> = (0..first as u64).map(|at| at..at + 1).collect();
        let boundary = FIND_WINDOW_BYTES as u64;
        expected.extend([boundary..boundary + 1, boundary + 2..boundary + 3]);
        assert_eq!(progress.matches, expected);
        assert_eq!(progress.total, first as u64 + 5);
        assert_eq!(progress.scanned, bytes.len() as u64);
    }

    #[test]
    fn regex_anchors_see_text_before_the_window() {
        let mut text = "y".repeat(FIND_WINDOW_BYTES - 1);
        text.push_str("ab\nab");
        let progress = scan(
            text.as_bytes(),
            "^ab",
            SearchOptions {
                regex: true,
                ..SearchOptions::default()
            },
        );
        assert_eq!(
            progress.matches,
            vec![(FIND_WINDOW_BYTES + 2) as u64..(FIND_WINDOW_BYTES + 4) as u64],
            "only the match at a real line start"
        );
    }

    #[test]
    fn invalid_regex_reports_an_error_without_matches() {
        let progress = scan(
            b"text",
            "(",
            SearchOptions {
                regex: true,
                ..SearchOptions::default()
            },
        );
        assert!(progress.error.is_some(), "error published");
        assert_eq!(progress.total, 0, "no count");
    }
}
