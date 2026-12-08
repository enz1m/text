//! The paged read-only text view, with find-match paint and line-index status.
//!
//! It realizes only the visible rows of the framework's paged state. Keyboard
//! routing, the byte-progress scrollbar and accessibility follow the shared
//! paged viewer; the status names the whole-file line count once the
//! background index completes.

use std::cell::Cell;
use std::ops::Range;

use enzui_core::paged_text::{
    PagedTextNavigation, PagedTextRow, PagedTextState, PagedTextViewport,
};
use enzui_core::semantics::{Role, Semantics};
use enzui_theme::{EnzTheme, FindMatchTokens, FontRole, MatchEmphasis, Palette, TypographyScale};
use enzui_widgets::focus_button::focus_button_maybe;
use enzui_widgets::keyboard_capture::keyboard_capture;
use enzui_widgets::offset_scrollbar::enz_offset_scrollbar;
use enzui_widgets::semantics_container::SemanticsContainer;
use enzui_widgets::text::{EnzText, TextSize, TextTone, enz_text, line_box_px};
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::widget::{column, container, row};
use iced::{Element, Length, Padding, Size};

use super::line_index::IndexStatus;
use crate::Message;

const ROW_PAD_Y: f32 = 2.0;
const GUTTER_WIDTH: f32 = 80.0;

// One retained match near the viewport, with whether it is the current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchMark {
    pub bytes: Range<u64>,
    pub current: bool,
}

pub(crate) struct LargeTextView<'a> {
    pub state: &'a PagedTextState,
    pub viewport: PagedTextViewport,
    pub published_rows: &'a Cell<Option<usize>>,
    pub index: IndexStatus,
    pub pending_goto: Option<u64>,
    pub selected_all: bool,
    pub marks: Vec<MatchMark>,
    pub label: String,
    pub id: iced::advanced::widget::Id,
    pub theme: &'a EnzTheme,
    pub typography: TypographyScale,
    pub text_size_px: f32,
    pub palette: Palette,
}

impl<'a> LargeTextView<'a> {
    fn row_height(&self) -> f32 {
        line_box_px(self.text_size_px) + 2.0 * ROW_PAD_Y
    }

    fn status_height(&self) -> f32 {
        let lines = if matches!(self.index, IndexStatus::Complete(_)) {
            1.0
        } else {
            2.0
        };
        lines * TextSize::Caption.resolve_line_height(Some(&self.typography))
    }

    fn document_text(&self, text: String) -> EnzText {
        enz_text(text)
            .size(TextSize::Body)
            .typography(self.typography)
            .size_px(self.text_size_px)
            .font_role(FontRole::Monospace)
            .font_from_theme(self.theme)
            .no_wrap()
    }

    pub(crate) fn into_element(self) -> Element<'a, Message> {
        iced::widget::responsive(move |allocation| self.element_at(allocation))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn element_at(&self, allocation: Size) -> Element<'a, Message> {
        let row_height = self.row_height();
        let body_height = if allocation.height.is_finite() {
            (allocation.height - self.status_height()).max(0.0)
        } else {
            24.0 * row_height
        };
        let visible_rows = ((body_height / row_height).floor() as usize).max(1);
        self.published_rows.set(Some(visible_rows));

        let frame = self.viewport.materialize_rows(self.state, visible_rows);
        let painted: &[PagedTextRow] = frame.visible_rows();
        let can_up = self.viewport.can_move_lines(self.state, visible_rows, -1);
        let can_down = self.viewport.can_move_lines(self.state, visible_rows, 1);
        let source_len = self.state.source_len();

        let mut body = column![].spacing(0).width(Length::Fill);
        // A short final page sits at the bottom, as the shared viewer does.
        if !painted.is_empty() && !can_down && can_up {
            let gap = visible_rows.saturating_sub(painted.len());
            if gap > 0 {
                body = body.push(
                    iced::widget::Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed(gap as f32 * row_height)),
                );
            }
        }
        for item in painted {
            body = body.push(self.row(item));
        }

        let status = self.status(painted);
        let visible_bytes = painted
            .first()
            .zip(painted.last())
            .map_or(0, |(first, last)| {
                last.byte_range.end.saturating_sub(first.byte_range.start)
            });
        let progress = if !can_down && can_up {
            1.0
        } else {
            painted
                .first()
                .map_or(self.viewport.anchor_byte, |row| row.byte_range.start) as f64
                / source_len.max(1) as f64
        };
        let viewport_extent = if !can_up && !can_down && !painted.is_empty() {
            1000.0
        } else {
            (visible_bytes as f64 / source_len.max(1) as f64 * 1000.0).clamp(0.001, 999.0) as f32
        };
        let scroll_range = 1000.0 - viewport_extent;
        let clipped: Element<'a, Message> = container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .into();
        let scroll_body = enz_offset_scrollbar(clipped)
            .content_len(if source_len == 0 { 0.0 } else { 1000.0 })
            .viewport_len(viewport_extent)
            .offset(progress as f32 * scroll_range)
            .scrollbar_tokens(enzui_theme::text_defaults::scrollbar())
            .backdrop(self.palette.background)
            .on_scroll_to(move |offset| {
                let fraction = (offset / scroll_range).clamp(0.0, 1.0);
                let byte = if fraction >= 1.0 {
                    source_len.saturating_sub(1)
                } else {
                    (f64::from(fraction) * source_len as f64) as u64
                };
                Message::PagedNavigate(PagedTextNavigation::SeekByte(byte))
            })
            .on_wheel(move |delta| {
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => (-y.round() as i32).clamp(-100, 100),
                    mouse::ScrollDelta::Pixels { y, .. } => {
                        (-(y / 20.0).round() as i32).clamp(-100, 100)
                    }
                };
                if (lines < 0 && can_up) || (lines > 0 && can_down) {
                    Message::PagedNavigate(PagedTextNavigation::Wheel(lines))
                } else {
                    Message::NoOp
                }
            });

        let (status_element, announcement) = status;
        let visual = column![scroll_body, status_element]
            .width(Length::Fill)
            .height(Length::Fill);
        let semantics = Semantics::new(Role::Document)
            .label(self.label.clone())
            .description(enzui_core::localization::text(
                "enzui-paged-text-description",
            ))
            .value(announcement);
        let focus_host = focus_button_maybe(visual, None)
            .id(self.id.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(0)
            .focusable_without_activation(true)
            .disabled_semantics(false)
            .semantics(semantics);
        let selected_all = self.selected_all;
        keyboard_capture(focus_host, move |key, modifiers| {
            match (key.as_ref(), modifiers) {
                (keyboard::Key::Character("a" | "A"), keyboard::Modifiers::CTRL) => {
                    return Some(Message::PagedSelectAll(true));
                }
                (keyboard::Key::Character("c" | "C"), keyboard::Modifiers::CTRL) => {
                    return Some(Message::PagedCopy);
                }
                (keyboard::Key::Named(Named::Escape), _) if selected_all => {
                    return Some(Message::PagedSelectAll(false));
                }
                _ => {}
            }
            navigation_for_key(key, modifiers).map(Message::PagedNavigate)
        })
    }

    fn row(&self, item: &PagedTextRow) -> Element<'a, Message> {
        let number = item.line_number.map_or_else(
            || "…".to_owned(),
            |n| {
                if item.continuation {
                    "·".to_owned()
                } else {
                    n.to_string()
                }
            },
        );
        let number_text = enz_text(number)
            .size(TextSize::Caption)
            .tone(TextTone::Muted)
            .typography(self.typography)
            .size_px(self.text_size_px)
            .font_role(FontRole::Monospace)
            .font_from_theme(self.theme)
            .no_wrap();
        let text: Element<'a, Message> = match self.highlighted_row(item) {
            Some(rich) => rich,
            None => self.document_text(item.text.clone()).into(),
        };
        let selection = self.selected_all.then_some(self.palette.surface_selected);
        row![
            container(number_text)
                .width(Length::Fixed(GUTTER_WIDTH))
                .padding(Padding::from([ROW_PAD_Y, 8.0])),
            container(text)
                .width(Length::Fill)
                .padding(Padding::from([ROW_PAD_Y, 4.0]))
                .style(move |_| iced::widget::container::Style {
                    background: selection.map(iced::Background::Color),
                    ..Default::default()
                }),
        ]
        .width(Length::Fill)
        .into()
    }

    // The row as spans with match fills, or `None` when no match touches it.
    fn highlighted_row(&self, item: &PagedTextRow) -> Option<Element<'a, Message>> {
        let pieces = row_pieces(&item.text, item.byte_range.start, &self.marks);
        if pieces.iter().all(|(_, emphasis)| emphasis.is_none()) {
            return None;
        }
        let template = self.document_text(String::new());
        let font = template.committed_font();
        let size = template.effective_size_px();
        let line_height = template.effective_line_height_px();
        let tokens = FindMatchTokens::from_palette(&self.palette);
        let ink = self.palette.text;
        let spans: Vec<iced::widget::text::Span<'a, ()>> = pieces
            .into_iter()
            .map(|(text, emphasis)| {
                let span = iced::widget::span(text).font(font);
                match emphasis {
                    Some(emphasis) => span
                        .background(tokens.fill(emphasis))
                        .color(tokens.ink_on(ink, emphasis)),
                    None => span.color(ink),
                }
            })
            .collect();
        Some(
            iced::widget::rich_text::<(), Message, iced::Theme>(spans)
                .size(size)
                .font(font)
                .wrapping(iced::widget::text::Wrapping::None)
                .line_height(iced::widget::text::LineHeight::Absolute(line_height.into()))
                .into(),
        )
    }

    fn status(&self, painted: &[PagedTextRow]) -> (Element<'a, Message>, String) {
        let total = self.state.source_len();
        let range = match (painted.first(), painted.last(), self.index) {
            (Some(first), Some(last), IndexStatus::Complete(totals)) => {
                match (first.line_number, last.line_number) {
                    (Some(a), Some(b)) => enzui_core::localized!("text-large-lines-of",
                        "first" => crate::i18n::number(a),
                        "last" => crate::i18n::number(b),
                        "total" => crate::i18n::number(totals.lines)),
                    _ => enzui_core::localized!("enzui-paged-text-viewer-bytes-of",
                        "start" => first.byte_range.start, "end" => last.byte_range.end, "total" => total),
                }
            }
            (Some(first), Some(last), _) => match (first.line_number, last.line_number) {
                (Some(a), Some(b)) => enzui_core::localized!("enzui-paged-text-viewer-lines-bytes-of",
                    "first-line" => a, "last-line" => b,
                    "start" => first.byte_range.start, "end" => last.byte_range.end, "total" => total),
                _ => enzui_core::localized!("enzui-paged-text-viewer-bytes-of",
                    "start" => first.byte_range.start, "end" => last.byte_range.end, "total" => total),
            },
            _ if self.state.failure().is_some() => enzui_core::localized!(
                "enzui-paged-text-viewer-text-unavailable-source-is-bytes", "bytes" => total),
            _ if total == 0 => enzui_core::localization::text(
                "enzui-paged-text-viewer-source-is-empty-0-bytes",
            ),
            _ => enzui_core::localized!(
                "enzui-paged-text-viewer-loading-requested-text-from-byte-source", "bytes" => total),
        };
        let index_line = match self.index {
            IndexStatus::Complete(_) => None,
            IndexStatus::Indexing { fraction } => {
                let percent = ((fraction * 100.0).floor() as u32).min(99);
                Some(match self.pending_goto {
                    Some(line) => enzui_core::localized!("text-large-indexing-goto",
                        "percent" => percent, "line" => crate::i18n::number(line)),
                    None => enzui_core::localized!("text-large-indexing-lines", "percent" => percent),
                })
            }
            IndexStatus::Failed => Some(enzui_core::localization::text(
                "enzui-paged-text-partial-index",
            )),
        };
        let caption = |text: String| {
            enz_text(text)
                .size(TextSize::Caption)
                .tone(TextTone::Muted)
                .typography(self.typography)
                .no_wrap()
        };
        let mut lines = column![caption(range.clone())].spacing(0);
        let announcement = match &index_line {
            Some(index) => {
                lines = lines.push(caption(index.clone()));
                enzui_core::localized!("enzui-paged-text-status", "status" => range, "line-status" => index.clone())
            }
            None => range,
        };
        let status = container(SemanticsContainer::leaf(
            lines,
            Semantics::new(Role::Status).label(announcement.clone()),
        ))
        .padding(Padding::from([0.0, enzui_theme::SpaceToken::Sm.px()]))
        .into();
        (status, announcement)
    }
}

// Split one display row into plain and highlighted pieces.
fn row_pieces(
    text: &str,
    row_start: u64,
    marks: &[MatchMark],
) -> Vec<(String, Option<MatchEmphasis>)> {
    let row_end = row_start + text.len() as u64;
    let mut pieces = Vec::new();
    let mut cursor = 0_usize;
    for mark in marks {
        if mark.bytes.end <= row_start || mark.bytes.start >= row_end {
            continue;
        }
        let mut start = (mark.bytes.start.max(row_start) - row_start) as usize;
        let mut end = (mark.bytes.end.min(row_end) - row_start) as usize;
        while start > cursor && !text.is_char_boundary(start) {
            start -= 1;
        }
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        let start = start.max(cursor);
        if end <= start {
            continue;
        }
        if let Some(plain) = text.get(cursor..start).filter(|s| !s.is_empty()) {
            pieces.push((plain.to_owned(), None));
        }
        if let Some(hit) = text.get(start..end) {
            pieces.push((
                hit.to_owned(),
                Some(if mark.current {
                    MatchEmphasis::Active
                } else {
                    MatchEmphasis::Inactive
                }),
            ));
        }
        cursor = end;
    }
    if let Some(rest) = text.get(cursor..).filter(|s| !s.is_empty()) {
        pieces.push((rest.to_owned(), None));
    }
    pieces
}

fn navigation_for_key(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
) -> Option<PagedTextNavigation> {
    if modifiers.alt() || modifiers.logo() {
        return None;
    }
    let navigation = match key.as_ref() {
        keyboard::Key::Named(Named::ArrowUp) => PagedTextNavigation::LineUp,
        keyboard::Key::Named(Named::ArrowDown) => PagedTextNavigation::LineDown,
        keyboard::Key::Named(Named::PageUp) => PagedTextNavigation::PageUp,
        keyboard::Key::Named(Named::PageDown) => PagedTextNavigation::PageDown,
        keyboard::Key::Named(Named::Home) => PagedTextNavigation::Home,
        keyboard::Key::Named(Named::End) => PagedTextNavigation::End,
        _ => return None,
    };
    // Ctrl only changes Home and End, to the document's ends as in the editor.
    if modifiers.control()
        && !matches!(
            navigation,
            PagedTextNavigation::Home | PagedTextNavigation::End
        )
    {
        return None;
    }
    Some(navigation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_pieces_split_around_matches_on_char_boundaries() {
        let marks = vec![
            MatchMark {
                bytes: 98..102,
                current: false,
            },
            MatchMark {
                bytes: 104..107,
                current: true,
            },
        ];
        let pieces = row_pieces("ab café x", 100, &marks);
        assert_eq!(
            pieces,
            vec![
                ("ab".to_owned(), Some(MatchEmphasis::Inactive)),
                (" c".to_owned(), None),
                ("afé".to_owned(), Some(MatchEmphasis::Active)),
                (" x".to_owned(), None),
            ],
            "a match starting before the row clips to it; a split scalar widens"
        );
        assert!(
            row_pieces("plain", 0, &[]).iter().all(|(_, e)| e.is_none()),
            "no marks, no highlight"
        );
    }
}
