//! TextApp document load reduce methods.

use super::*;

impl TextApp {
    pub(crate) fn reduce_document_document_loaded(
        &mut self,
        tab_id: String,
        workspace: Option<PathBuf>,
        path: PathBuf,
        token: large_doc::LoadToken,
        reason: LoadReason,
        result: Result<large_doc::LoadedDocument, document_failure::DocumentFailure>,
    ) -> Task<Message> {
        if self
            .load_debt
            .get(&tab_id)
            .is_some_and(|pending| pending.path == path && pending.token == token)
        {
            self.load_debt.remove(&tab_id);
        }
        let task = self.finish_document_load(&tab_id, &path, workspace, token, reason, result);
        // A reload of the active tab retires the search binding computed
        // against the previous generation, so no stale highlight paints and no
        // stale replace lands on the new bytes.
        if tab_id == self.model.active_tab_id {
            self.retire_search_for_active_change();
        }
        task
    }
    pub(crate) fn reduce_document_paged_page_loaded(
        &mut self,
        tab_id: String,
        token: large_doc::LoadToken,
        result: enzui_core::paged_text::PagedTextResult,
    ) -> Task<Message> {
        self.paged_retry_blocked.remove(&tab_id);
        // `token` rejects a page whose tab was closed, reloaded or reopened; the
        // framework's `apply` rejects a superseded document identity/generation.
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
        match doc.apply_page(result) {
            Some(operation) => self.paged_page_task(tab_id, token, operation),
            None => Task::none(),
        }
    }
    pub(crate) fn reduce_document_paged_navigate(
        &mut self,
        movement: enzui_core::paged_text::PagedTextNavigation,
    ) -> Task<Message> {
        let id = self.model.active_tab_id.clone();
        let Some(tab) = self.model.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Task::none();
        };
        let token = tab.load_token;
        let Some(doc) = tab.buffer.large_mut() else {
            return Task::none();
        };
        match doc.navigate(movement) {
            Some(operation) => self.paged_page_task(id, token, operation),
            None => Task::none(),
        }
    }

    pub(crate) fn reduce_document_large_scan_tick(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for index in 0..self.model.tabs.len() {
            let tab = &mut self.model.tabs[index];
            let (tab_id, token) = (tab.id.clone(), tab.load_token);
            let Some(doc) = tab.buffer.large_mut() else {
                continue;
            };
            let outcome = doc.poll();
            if let Some(operation) = outcome.page {
                tasks.push(self.paged_page_task(tab_id.clone(), token, operation));
            }
            if let Some((source, lookup)) = outcome.goto {
                tasks.push(self.large_goto_task(tab_id, token, source, lookup));
            }
        }
        Task::batch(tasks)
    }

    // Resolve a line of a paged document off the reducer.
    pub(crate) fn large_goto_task(
        &self,
        tab_id: String,
        token: large_doc::LoadToken,
        source: std::sync::Arc<dyn enzui_core::paged_text::PagedTextSource>,
        lookup: large_doc::LineLookup,
    ) -> Task<Message> {
        let worker_localizer = enzui_core::localization::current();
        let task = self.blocking_tasks.submit(0, move |_| {
            worker_localizer.scope(|| {
                large_doc::resolve_line_start(source.as_ref(), lookup)
                    .map_err(|error| error.user_summary())
            })
        });
        Task::perform(task, move |settlement| Message::LargeGotoResolved {
            tab_id: tab_id.clone(),
            token,
            result: settlement
                .into_result()
                .unwrap_or_else(|_| Err(enzui_core::localization::text("text-large-goto-failed"))),
        })
    }

    // Go to one-based `line` of the active paged document.
    pub(crate) fn large_goto(&mut self, line: u64) -> Task<Message> {
        let id = self.model.active_tab_id.clone();
        let Some(tab) = self.model.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Task::none();
        };
        let token = tab.load_token;
        let Some(doc) = tab.buffer.large_mut() else {
            return Task::none();
        };
        match doc.goto(line) {
            large_doc::GotoPlan::Resolve(source, lookup) => {
                self.large_goto_task(id, token, source, lookup)
            }
            large_doc::GotoPlan::Waiting | large_doc::GotoPlan::Unsupported => Task::none(),
        }
    }

    pub(crate) fn reduce_document_large_goto_resolved(
        &mut self,
        tab_id: String,
        token: large_doc::LoadToken,
        result: Result<Option<u64>, String>,
    ) -> Task<Message> {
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
        match result {
            Ok(Some(byte)) => {
                match doc.navigate(enzui_core::paged_text::PagedTextNavigation::SeekByte(byte)) {
                    Some(operation) => self.paged_page_task(tab_id, token, operation),
                    None => Task::none(),
                }
            }
            Ok(None) => Task::none(),
            Err(message) => {
                self.picker.failure = Some(message);
                Task::none()
            }
        }
    }

    // Reload the active paged document into the editor.
    pub(crate) fn reduce_document_large_edit_anyway(&mut self) -> Task<Message> {
        let id = self.model.active_tab_id.clone();
        let Some(tab) = self.model.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Task::none();
        };
        let Some(doc) = tab.buffer.large() else {
            return Task::none();
        };
        if !doc.can_edit_anyway() {
            return Task::none();
        }
        let Some(path) = tab.file_path.clone() else {
            return Task::none();
        };
        tab.allow_large_edit = true;
        let workspace = tab.workspace_root.clone();
        self.begin_load(&id, &path, workspace, LoadReason::Reload)
    }

    // Move the current match of the active paged document.
    pub(crate) fn large_find_step(&mut self, step: large_doc::FindStep) -> Task<Message> {
        let id = self.model.active_tab_id.clone();
        let Some(tab) = self.model.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Task::none();
        };
        let token = tab.load_token;
        let Some(doc) = tab.buffer.large_mut() else {
            return Task::none();
        };
        match doc.step_find(step) {
            Some(operation) => self.paged_page_task(id, token, operation),
            None => Task::none(),
        }
    }

    // Restart the active paged document's Find with the bar's query and options.
    pub(crate) fn restart_large_find(&mut self) {
        let query = self.model.search.query.clone();
        let options = self.model.search.options;
        if let Some(doc) = self.model.active_tab_mut().buffer.large_mut() {
            doc.start_find(&query, options);
        }
    }

    // Re-read the active file as `encoding`, which later reloads keep using.
    pub(crate) fn reduce_document_reopen_with_encoding(
        &mut self,
        encoding: crate::encoding::TextEncoding,
    ) -> Task<Message> {
        self.model.encoding_menu = None;
        let id = self.model.active_tab_id.clone();
        let Some(tab) = self.model.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Task::none();
        };
        let Some(path) = tab.file_path.clone() else {
            return restore_focus_task(encoding_pill_id());
        };
        if tab.dirty {
            self.picker.failure = Some(enzui_core::localized!("text-encoding-reopen-dirty",
                "name" => crate::safe_text::bounded_inline(&tab.title())));
            return restore_focus_task(encoding_pill_id());
        }
        tab.chosen_encoding = Some(encoding);
        let workspace = tab.workspace_root.clone();
        let load = self.begin_load(&id, &path, workspace, LoadReason::Reload);
        Task::batch([load, restore_focus_task(encoding_pill_id())])
    }

    pub(crate) fn reduce_document_save_with_encoding(
        &mut self,
        encoding: crate::encoding::TextEncoding,
    ) -> Task<Message> {
        self.model.encoding_menu = None;
        if !self.refuse_capability(large_doc::Capability::Save) {
            self.model.active_tab_mut().set_save_encoding(encoding);
        }
        restore_focus_task(encoding_pill_id())
    }
}
