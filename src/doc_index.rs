//! Logical line counts and native edit-delta byte totals.
//!
//! Native editor position indexes are UTF-8 bytes, not character columns.

pub(crate) fn statistics_line_count(snapshot: &enzui_core::chunked_text::TextSnapshot) -> usize {
    let editor_lines = snapshot.line_count();
    let ends_at_empty_line = snapshot.line_start(editor_lines - 1) == Some(snapshot.len());
    editor_lines - usize::from(ends_at_empty_line)
}

// How many bytes one applied `EditDelta` inserted and deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DeltaBytes {
    pub inserted: usize,
    pub deleted: usize,
}
