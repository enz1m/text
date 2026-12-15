//! TextApp widget id and focus-restore helpers.

use super::*;
use iced::advanced::widget::{
    Operation,
    operation::{Focusable, Outcome},
};

pub(crate) fn stats_button_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.status.stats")
}

pub(crate) fn language_pill_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.status.language")
}

pub(crate) fn encoding_pill_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.status.encoding")
}

pub(crate) fn line_ending_pill_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.status.line-ending")
}

pub(crate) fn settings_invoker_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.titlebar.overflow")
}

pub(crate) fn tab_list_button_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.titlebar.tab-list")
}

pub(crate) fn editor_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.editor")
}

pub(crate) fn focus_unclaimed_editor() -> Task<Message> {
    operate(FocusUnclaimedEditor::default())
}

#[derive(Default)]
struct FocusUnclaimedEditor {
    has_focus: bool,
}

impl Operation<Message> for FocusUnclaimedEditor {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        operate(self);
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: iced::Rectangle,
        state: &mut dyn Focusable,
    ) {
        self.has_focus |= state.is_focused();
    }

    fn finish(&self) -> Outcome<Message> {
        if self.has_focus {
            Outcome::None
        } else {
            Outcome::Chain(Box::new(enzui_core::focus::RestoreFocus::new(editor_id())))
        }
    }
}

pub(crate) fn find_field_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.find.query")
}

pub(crate) fn replace_field_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.find.replacement")
}

pub(crate) fn find_close_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.find.close")
}

pub(crate) fn goto_close_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.goto.close")
}

// `enz_text_field` has no focus-on-mount, so `Message::OpenGoto` focuses
// this id.
pub(crate) fn goto_field_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("enzim-text.goto.query")
}

// Uses [`enzui_widgets::modal_host::restore_focus_operation`], which is a
// no-op when `id` is not in the rendered tree.
pub(crate) fn restore_focus_task(id: iced::advanced::widget::Id) -> Task<Message> {
    match restore_focus_operation_for(&id) {
        Some(op) => iced::advanced::widget::operate(op),
        None => Task::none(),
    }
}

pub(crate) fn restore_focus_operation_for(
    id: &iced::advanced::widget::Id,
) -> Option<Box<dyn iced::advanced::widget::Operation<Message>>> {
    use enzui_core::modal::DismissCause;
    use enzui_widgets::modal_host::{ModalHostEvent, restore_focus_operation};
    restore_focus_operation::<Message>(ModalHostEvent::Dismissed(DismissCause::Escape), Some(id))
}
