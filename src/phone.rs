//! Phone-only code: which page shows (the documents list, a document's editor, the workspaces),
//! the phone layout and the Back key.

use super::*;

// Phone: which page shows (the documents list, a document's editor, the workspaces), and whether
// a document the user asked to open should come up in the editor when it arrives
use std::sync::atomic::{AtomicBool, Ordering};
static EDITING: AtomicBool = AtomicBool::new(false);
static WORKSPACES: AtomicBool = AtomicBool::new(false);
static OPEN_PENDING: AtomicBool = AtomicBool::new(false);
pub(crate) fn editing() -> bool {
    EDITING.load(Ordering::Relaxed)
}
pub(crate) fn set_editing(on: bool) {
    EDITING.store(on, Ordering::Relaxed);
    if on {
        WORKSPACES.store(false, Ordering::Relaxed);
    }
}
pub(crate) fn workspaces() -> bool {
    WORKSPACES.load(Ordering::Relaxed)
}
pub(crate) fn set_workspaces(on: bool) {
    WORKSPACES.store(on, Ordering::Relaxed);
}
pub(crate) fn open_pending() -> bool {
    OPEN_PENDING.load(Ordering::Relaxed)
}
pub(crate) fn set_open_pending(on: bool) {
    OPEN_PENDING.store(on, Ordering::Relaxed);
}

impl TextApp {
    /// Phone: a documents page (open documents, New, Open), and each document as its own editor
    /// page with Back
    pub(crate) fn view_phone(&self) -> Element<'_, Message> {
        use enzui_widgets::phone::{enz_header_button, enz_page_header, enz_phone_frame};
        use iced::widget::{button, column, container, row, scrollable, text};
        let p = self.palette();
        let title_of = |tab: &crate::model::Tab| {
            tab.file_path
                .as_ref()
                .and_then(|f| f.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| enzui_core::localization::text("text-untitled-f59ab8").to_string())
        };
        if crate::phone::editing() && !self.model.tabs.is_empty() {
            let active = self.model.tabs.iter().find(|t| t.id == self.model.active_tab_id);
            let name = active.map(title_of).unwrap_or_default();
            let dirty = active.is_some_and(|t| t.dirty);
            // the desktop titlebar's own actions (Save and Find inline, the rest in its menu)
            // behind a Back button and the document's name
            let header = enz_title_bar()
                .file_name_title(true)
                .leading(enz_header_button("arrow-left", Message::PhoneBack))
                .title(if dirty { format!("{name} \u{2022}") } else { name })
                .actions(self.titlebar_actions(), Message::ToggleOverflowMenu)
                .action_dismiss(Message::CloseOverflowMenu)
                .action_overflow_trigger_id(settings_invoker_id())
                .overflow_open(self.model.overflow_menu_open)
                .into_element();
            return enz_phone_frame(Some(header), self.view_content_pane(), None);
        }
        if crate::phone::workspaces() {
            let header = enz_page_header(
                enzui_core::localization::text("text-workspaces-137726").to_string(),
                Some(Message::PhoneBack),
                vec![],
            );
            return enz_phone_frame(Some(header), self.view_document_sidebar(), None);
        }
        let mut list = column![].spacing(2).width(iced::Length::Fill);
        for tab in &self.model.tabs {
            let name = title_of(tab);
            let detail = match &tab.file_path {
                Some(f) => f.parent().map(|d| d.display().to_string()).unwrap_or_default(),
                None => "Not saved yet".to_owned(),
            };
            let lines = tab.content.line_count();
            let pressed = p.surface_selected;
            let accent = p.accent;
            let open = button(
                    row![
                        container(enzui_widgets::enz_icon("file-text").size(22.0).tint(accent).into_element())
                            .center_x(iced::Length::Fixed(44.0))
                            .center_y(iced::Length::Fixed(44.0))
                            .style(move |_| container::Style {
                                background: Some(iced::Background::Color(iced::Color { a: 0.14, ..accent })),
                                border: iced::Border { radius: 12.0.into(), ..Default::default() },
                                ..Default::default()
                            }),
                        column![
                            text(if tab.dirty { format!("{name} •") } else { name }).size(16.0).color(p.text),
                            text(format!("{detail} · {lines} line{}", if lines == 1 { "" } else { "s" }))
                                .size(12.5)
                                .color(p.text_muted)
                                .wrapping(text::Wrapping::None),
                        ]
                        .spacing(3)
                        .width(iced::Length::Fill),
                    ]
                    .spacing(14)
                    .align_y(iced::Alignment::Center),
                )
                .on_press(Message::PhoneOpenTab(tab.id.clone()))
                .padding([10, 18])
                .width(iced::Length::Fill)
                .style(move |_, st| button::Style {
                    background: matches!(st, button::Status::Pressed).then_some(iced::Background::Color(pressed)),
                    ..Default::default()
                });
            // close a document from the list (unsaved changes still ask first)
            list = list.push(
                row![open, enz_header_button("x", Message::CloseTab(tab.id.clone()))]
                    .align_y(iced::Alignment::Center)
                    .padding(iced::Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 }),
            );
        }
        // New and Open beside the title, the rest in the menu
        let action = |id: &'static str, icon: &'static str, label: String, message: Message, priority: u32| {
            crate::TitlebarActionItem::icon(id, icon, label, message).priority(priority)
        };
        let t = |id: &str| enzui_core::localization::text(id).to_string();
        let settings = crate::ToolbarAction::Settings;
        let header = enz_title_bar()
            .title("Text")
            .actions(
                vec![
                    action("text-phone-open", "folder-open", crate::ToolbarAction::Open.overflow_label(), Message::OpenFile, 1),
                    action("text-phone-new", "plus", t("text-new-document-1b2684"), Message::PhoneNewTab, 2),
                    action("text-phone-workspaces", "folder-tree", t("text-workspaces-137726"), Message::PhoneWorkspaces, 0),
                    action("text-phone-settings", settings.icon(), settings.overflow_label(), settings.message(), 0),
                ],
                Message::ToggleOverflowMenu,
            )
            .action_dismiss(Message::CloseOverflowMenu)
            .action_overflow_trigger_id(settings_invoker_id())
            .overflow_open(self.model.overflow_menu_open)
            .into_element();
        enz_phone_frame(Some(header), scrollable(list).height(iced::Length::Fill).into(), None)
    }

    /// Phone Back.
    pub(crate) fn phone_back(&mut self) -> Task<Message> {
        // the top thing first, as Escape would: the file chooser, the unsaved-changes
        // question, a dialog, settings; then the editor goes back to the documents
        if self.picker.fallback_is_open() {
            return self.update(Message::PickerEvent(
                enzui_widgets::file_chooser::FallbackEvent::Cancel,
            ));
        }
        // menus / popovers first (language menu, tab list, overflow, a workspace's menu)
        if self.model.language_menu_open
            || self.model.tab_list_open
            || self.model.overflow_menu_open
        {
            return self.update(Message::DismissPopovers);
        }
        if self.workspace_context_menu.is_open() {
            self.workspace_context_menu.close();
            return Task::none();
        }
        // a stacked dialog (Statistics, Shortcuts, Remove workspace) closes like its own
        // Close / Cancel
        {
            use crate::dialog_focus::DialogFocusKind;
            match self.dialogs.topmost() {
                Some(DialogFocusKind::Stats) => return self.update(Message::CloseStats),
                Some(DialogFocusKind::Shortcuts) => {
                    return self.update(Message::CloseShortcuts);
                }
                Some(DialogFocusKind::WorkspaceRemove)
                    if self.pending_workspace_remove.is_some() =>
                {
                    return self.update(Message::WorkspaceRemoveEvent(
                        enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(
                            enzui_core::modal::DismissCause::Escape,
                        ),
                    ));
                }
                _ => {}
            }
        }
        if self.model.pending_close.is_some() {
            return self.update(Message::CloseConfirmEvent(
                enzui_widgets::save_changes_dialog::SaveChangesEvent::Action(
                    enzui_widgets::save_changes_dialog::SaveChangesAction::Cancel,
                ),
            ));
        }
        if self.dialog_focus.is_some() {
            return self.update(Message::DialogEvent(
                enzui_widgets::modal_host::ModalHostEvent::Dismissed(
                    enzui_core::modal::DismissCause::Escape,
                ),
            ));
        }
        if self.settings_focus.is_some() {
            return self.update(Message::SettingsDialogEvent(
                enzui_widgets::modal_host::ModalHostEvent::Dismissed(
                    enzui_core::modal::DismissCause::Escape,
                ),
            ));
        }
        if self.model.overflow_menu_open {
            return self.update(Message::CloseOverflowMenu);
        }
        // the go-to-line and find / replace bars close before leaving the editor
        if self.model.goto_open {
            return self.update(Message::CloseGoto);
        }
        if self.model.search.open {
            return self.update(Message::CloseFind);
        }
        crate::phone::set_open_pending(false);
        if crate::phone::editing() {
            crate::phone::set_editing(false);
        } else if crate::phone::workspaces() {
            crate::phone::set_workspaces(false);
        }
        Task::none()
    }
}
