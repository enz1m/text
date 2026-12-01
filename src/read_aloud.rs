use crate::{Message, TextApp, i18n};
use enzui_core::chunked_text::TextSnapshot;
use enzui_widgets::{enz_text::enz_text, status_bar::StatusBarItem};
use iced::{Element, Task, task::Handle};
use std::ops::Range;
use std::process::Stdio;

const PCM_TEXT_LIMIT: usize = 4096;

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Start,
    Stop,
    Done(u64, Result<(), &'static str>),
}

#[derive(Default)]
pub(crate) struct State {
    parent_exports: Option<enzui_widgets::export_pool::ExportPoolOwner>,
    generation: u64,
    task: Option<Handle>,
    tab: Option<String>,
    error: Option<&'static str>,
}

impl TextApp {
    pub(crate) fn reconcile_read_aloud(&mut self) {
        if self
            .read_aloud
            .tab
            .as_ref()
            .is_some_and(|id| id != &self.model.active_tab_id)
        {
            self.read_aloud.task = None;
            self.read_aloud.tab = None;
            self.read_aloud.error = None;
        }
    }

    pub(crate) fn update_read_aloud(&mut self, action: Action) -> Task<Message> {
        match action {
            Action::Stop => {
                self.read_aloud.task = None;
                self.read_aloud.tab = None;
                self.read_aloud.error = None;
            }
            Action::Done(generation, result) if generation == self.read_aloud.generation => {
                if self.read_aloud.task.take().is_some() {
                    self.read_aloud.error = result.err();
                }
            }
            Action::Start if self.read_aloud.task.is_none() => {
                let tab = self.model.active_tab();
                if tab.loading || tab.buffer.large().is_some() {
                    return Task::none();
                }
                if tab.document().is_empty() {
                    self.read_aloud.error = Some("There is no text to read.");
                    return Task::none();
                }
                let selection = tab.virtual_selection_range().or_else(|| {
                    let range = tab.content.selection_range()?;
                    let byte = |position: iced::widget::text_editor::Position| {
                        tab.document()
                            .byte_of_line_column(position.line, position.index)
                    };
                    let (a, b) = (byte(range.start), byte(range.end));
                    (a != b).then(|| a.min(b)..a.max(b))
                });
                let snapshot = tab.snapshot_handle();
                let range = selection.unwrap_or(0..snapshot.len());
                self.read_aloud.tab = Some(tab.id.clone());
                self.read_aloud.error = None;
                self.read_aloud.generation = self.read_aloud.generation.wrapping_add(1);
                let generation = self.read_aloud.generation;
                let job = move |parent| {
                    Task::perform(
                        read(snapshot.clone(), range.clone(), parent),
                        move |result| Message::ReadAloud(Action::Done(generation, result)),
                    )
                };
                let task = if std::path::Path::new("/.flatpak-info").exists() {
                    with_parent(
                        &mut self.read_aloud.parent_exports,
                        generation,
                        move |parent| match parent {
                            Some(parent) => job(Some(parent)),
                            None => Task::done(Message::ReadAloud(Action::Done(
                                generation,
                                Err("The AI permission prompt could not open."),
                            ))),
                        },
                    )
                } else {
                    job(None)
                };
                let (task, handle) = task.abortable();
                self.read_aloud.task = Some(handle.abort_on_drop());
                return task;
            }
            _ => {}
        }
        Task::none()
    }

    pub(crate) fn read_aloud_button(&self) -> StatusBarItem<'_, Message> {
        let (label, action) = if self.read_aloud.task.is_some() {
            ("Stop reading", Action::Stop)
        } else {
            ("Read aloud", Action::Start)
        };
        StatusBarItem::action(i18n::domain_text(label), Message::ReadAloud(action))
            .id(iced::advanced::widget::Id::new("text-read-aloud"))
    }

    pub(crate) fn view_read_aloud_error(&self) -> Element<'_, Message> {
        self.read_aloud.error.map_or_else(
            || iced::widget::Space::new().into(),
            |error| enz_text(i18n::domain_text(error)).into(),
        )
    }
}

async fn read(
    snapshot: TextSnapshot,
    range: Range<usize>,
    parent: Option<enzui_wayland::ParentExport>,
) -> Result<(), &'static str> {
    if parent.is_some() && range.len() > PCM_TEXT_LIMIT {
        return Err("Select a shorter passage for Read aloud.");
    }
    let client = enzui_ai::Client::session().await.map_err(ai_error)?;
    let mut start = range.start;
    while start < range.end {
        let end = snapshot.floor_char_boundary((start + PCM_TEXT_LIMIT).min(range.end));
        let input = snapshot
            .slice_to_string(start..end)
            .ok_or("Could not read the selected text.")?;
        let length = if end < range.end {
            input
                .char_indices()
                .rev()
                .take_while(|(offset, _)| *offset >= input.len() / 2)
                .find_map(|(offset, ch)| ch.is_whitespace().then_some(offset + ch.len_utf8()))
                .unwrap_or(input.len())
        } else {
            input.len()
        };
        start += length;
        let input = input.get(..length).unwrap_or_default().trim();
        if input.is_empty() {
            continue;
        }
        let options = parent
            .as_ref()
            .map_or_else(enzui_ai::Options::new, |parent| {
                enzui_ai::Options::new().parent_window(parent.parent_handle().as_str())
            });
        let (request, pcm) = client
            .synthesize(input, options.timeout(std::time::Duration::from_secs(600)))
            .await
            .map_err(ai_error)?;
        let mut player = if parent.is_some() {
            let mut command = tokio::process::Command::new("/usr/bin/paplay");
            command.args([
                "--raw",
                "--rate=24000",
                "--channels=1",
                "--format=s16le",
                "--client-name=Text",
                "--stream-name=Read aloud",
                "--property=media.role=accessibility",
            ]);
            command
        } else {
            let mut command = tokio::process::Command::new("/usr/bin/pw-cat");
            command.args([
                "--playback",
                "--raw",
                "--rate=24000",
                "--channels=1",
                "--format=s16",
                "--media-role=Accessibility",
                "-",
            ]);
            command
        };
        let mut player = player
            .stdin(Stdio::from(pcm))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Read aloud could not start audio playback.")?;
        tokio::try_join!(async { request.result().await.map_err(ai_error) }, async {
            match player.wait().await {
                Ok(status) if status.success() => Ok(()),
                _ => Err("Read aloud could not play audio."),
            }
        })?;
    }
    drop(parent);
    Ok(())
}

fn ai_error(error: enzui_ai::Error) -> &'static str {
    match error {
        enzui_ai::Error::Unavailable | enzui_ai::Error::NotInstalled { .. } => {
            "Install a speech voice in Settings to use Read aloud."
        }
        enzui_ai::Error::Disabled => "Speech synthesis is disabled in Settings.",
        enzui_ai::Error::Busy { .. } => "Local AI is busy. Try again in a moment.",
        _ => "Read aloud could not complete the request.",
    }
}

fn with_parent(
    exports: &mut Option<enzui_widgets::export_pool::ExportPoolOwner>,
    generation: u64,
    submit: impl FnMut(Option<enzui_wayland::ParentExport>) -> Task<Message> + Send + Clone + 'static,
) -> Task<Message> {
    let pool = exports
        .get_or_insert_with(|| {
            enzui_widgets::export_pool::ExportPoolOwner::start()
                .unwrap_or_else(|_| enzui_widgets::export_pool::ExportPoolOwner::unavailable())
        })
        .dispatcher();
    iced::window::latest().then(move |window| {
        let mut submit = submit.clone();
        let Some(window) = window else {
            return submit(None);
        };
        enzui_widgets::portal_parent::export_parent_task(
            &pool,
            generation,
            window,
            enzui_core::portal::cancel::PortalCancel::new(),
            std::time::Duration::from_secs(3),
        )
        .then(move |handoff| {
            let export = handoff
                .take()
                .and_then(|settlement| settlement.into_result().ok())
                .and_then(|adoption| match adoption {
                    enzui_wayland::ParentAdoption::Parented { export, .. } => Some(export),
                    _ => None,
                });
            submit(export)
        })
    })
}
