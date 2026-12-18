//! Clipboard commands for viewport editors and paged documents.

use enzui_core::paged_text::PagedTextSource;

use super::*;

impl TextApp {
    pub(crate) fn reduce_clipboard_paged_copy(&mut self) -> Task<Message> {
        let tab = self.model.active_tab_mut();
        let Some(doc) = tab.buffer.large_mut() else {
            return Task::none();
        };
        let Some(source) = doc.selected_source().filter(|_| !doc.copy_pending) else {
            return Task::none();
        };
        doc.copy_pending = true;
        let byte_len = doc.byte_len;
        let tab_id = tab.id.clone();
        let token = tab.load_token;
        let locale = enzui_core::localization::current();
        let task = self.blocking_tasks.submit(0, move |_| {
            locale.scope(|| read_paged_clipboard_text(source.as_ref(), byte_len))
        });
        Task::perform(task, move |settlement| Message::PagedCopyCompleted {
            tab_id,
            token,
            result: settlement
                .into_result()
                .map_err(|error| error.to_string())
                .flatten(),
        })
    }

    pub(crate) fn finish_paged_copy(
        &mut self,
        tab_id: &str,
        token: large_doc::LoadToken,
        result: Result<String, String>,
    ) -> Task<Message> {
        let active = self.model.active_tab_id == tab_id;
        let Some(tab) = self
            .model
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id && tab.load_token == token)
        else {
            return Task::none();
        };
        let Some(doc) = tab.buffer.large_mut() else {
            return Task::none();
        };
        doc.copy_pending = false;
        if !active || !doc.selected_all {
            return Task::none();
        }
        match result {
            Ok(text) => iced::clipboard::write(text).map(|_| Message::NoOp),
            Err(error) => {
                self.picker.failure = Some(enzui_core::localized!(
                    "text-large-copy-failed", "error" => error
                ));
                Task::none()
            }
        }
    }

    pub(crate) fn reduce_clipboard_virtual_copy(&mut self) -> Task<Message> {
        let Some(text) = self.model.active_tab().virtual_selected_text() else {
            return Task::none();
        };
        iced::clipboard::write(text).map(|_| Message::NoOp)
    }
    pub(crate) fn reduce_clipboard_virtual_cut(&mut self) -> Task<Message> {
        if self.model.active_tab().is_read_only() {
            return Task::none();
        }
        // An exhausted tab admits no cut; the clipboard write is skipped too so
        // cut cannot degrade to copy.
        if self.refuse_if_authority_exhausted() {
            return Task::none();
        }
        // A cross-line cut can be refused; a refusal writes neither document nor
        // clipboard.
        let text = match self.model.active_tab_mut().cut_virtual_selection() {
            model::VirtualCutOutcome::Cut(text) => text,
            model::VirtualCutOutcome::Nothing => return Task::none(),
            model::VirtualCutOutcome::RefusedOverlongLine { line, bytes, limit } => {
                self.publish_overlong_refusal(line, bytes, limit);
                self.sync_cursor_readout();
                return Task::none();
            }
        };
        self.model.active_tab_mut().dirty = true;
        self.model.active_tab_mut().note_editor_action();
        if self.model.search.open {
            self.recompute_search();
        }
        self.sync_cursor_readout();
        iced::clipboard::write(text).map(|_| Message::NoOp)
    }
}

fn read_paged_clipboard_text(
    source: &dyn PagedTextSource,
    byte_len: u64,
) -> Result<String, String> {
    let unreadable = || enzui_core::localization::text("enzui-source-unreadable");
    let len = usize::try_from(byte_len).map_err(|_| unreadable())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| unreadable())?;
    while bytes.len() < len {
        let size = (len - bytes.len()).min(64 * 1024);
        let chunk = source
            .read_at(bytes.len() as u64, size)
            .map_err(|error| error.user_summary())?;
        if chunk.len() != size {
            return Err(unreadable());
        }
        bytes.extend(chunk);
    }
    String::from_utf8(bytes).map_err(|_| unreadable())
}
