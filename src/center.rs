//! Text's enzui-center functions, behind the `center` feature.
//!
//! Document-level only: list, read (bounded), open a new document, switch,
//! and insert text at the caret of the active document. Reads are sensitive
//! (names and contents are the user's); insertion accepts one-shot consent
//! only. Every mutation is an ordinary [`Message`] through [`TextApp::update`],
//! so read-only, large-document and line-ending rules apply exactly as they
//! do to typing.

use std::sync::Arc;

use enzui_agent::center::{
    AppFunction, AppFunctionRegistry, AppMetadata, CenterFailure, CenterHost, CenterOutcome,
    CenterProvision, CenterTurn, ConnectorEvent, ConsentScope, FunctionRisk, FunctionSpec, Subject,
    SubjectLabel, object_schema,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;

pub(crate) const CENTER_APP_ID: &str = "dev.enzim.Text";
pub(crate) const READ_TEXT_BYTES: usize = 16 * 1024;
pub(crate) const INSERT_TEXT_BYTES: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CenterCall {
    ListDocuments,
    ReadDocument { document_id: String },
    NewDocument,
    SwitchDocument { document_id: String },
    InsertText { document_id: String, text: String },
    AppendText { document_id: String, text: String },
    Describe(Box<CenterCall>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentArgs {
    document_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InsertArgs {
    document_id: String,
    text: String,
}

// Internal tab numbers restart with the app. A grant must never follow a
// reused number or a tab repurposed for a different file.
fn document_id(tab: &model::Tab) -> String {
    use std::hash::BuildHasher;
    static INSTANCE: std::sync::OnceLock<std::hash::RandomState> = std::sync::OnceLock::new();
    let key = INSTANCE.get_or_init(std::hash::RandomState::new);
    let id = key.hash_one((&tab.id, &tab.file_path));
    format!(
        "{} · {id:016x}",
        tab.title().chars().take(50).collect::<String>()
    )
}

fn document_id_result() -> Value {
    object_schema(json!({"document_id": {"type": "string"}}), &["document_id"])
}

// Keep the runtime catalogue in English so saved permission hashes survive locale changes.
pub(crate) fn registry() -> AppFunctionRegistry<CenterCall> {
    crate::i18n::for_locales(vec![enzui_core::localization::Locale::default()])
        .scope(localized_registry)
}

fn localized_registry() -> AppFunctionRegistry<CenterCall> {
    let scopes = vec![
        ConsentScope::Once,
        ConsentScope::Session,
        ConsentScope::Always,
    ];
    let list = FunctionSpec::new(
        "list_documents",
        enzui_core::localization::text("text-list-documents-ba70e8"),
        enzui_core::localization::text("text-lists-the-open-documents-id-title-unsaved-81b34f"),
        object_schema(json!({}), &[]),
        object_schema(
            json!({"documents": {"type": "array", "items": object_schema(json!({
                "document_id": {"type": "string"},
                "title": {"type": "string"},
                "dirty": {"type": "boolean"},
                "active": {"type": "boolean"}
            }), &["document_id", "title", "dirty", "active"])}}),
            &["documents"],
        ),
        FunctionRisk::SensitiveRead,
        scopes.clone(),
    );
    let read = FunctionSpec::new(
        "read_document",
        enzui_core::localization::text("text-read-a-document-ff9c31"),
        enzui_core::localization::text("text-returns-the-start-of-a-document-s-183a89"),
        object_schema(
            json!({"document_id": {"type": "string", "maxLength": 256}}),
            &["document_id"],
        ),
        object_schema(
            json!({
                "document_id": {"type": "string"},
                "title": {"type": "string"},
                "text": {"type": "string"},
                "truncated": {"type": "boolean"}
            }),
            &["document_id", "title", "text", "truncated"],
        ),
        FunctionRisk::SensitiveRead,
        vec![ConsentScope::Once],
    )
    .required_capabilities(vec!["consent.exact-target".into()]);
    let new_document = FunctionSpec::new(
        "new_document",
        enzui_core::localization::text("text-new-document-1b2684"),
        enzui_core::localization::text("text-opens-a-new-empty-document-and-makes-52542e"),
        object_schema(json!({}), &[]),
        document_id_result(),
        FunctionRisk::Mutating,
        scopes,
    );
    let switch = FunctionSpec::new(
        "switch_document",
        enzui_core::localization::text("text-switch-document-537b4c"),
        enzui_core::localization::text("text-makes-the-document-with-this-id-the-0f2948"),
        object_schema(
            json!({"document_id": {"type": "string", "maxLength": 256}}),
            &["document_id"],
        ),
        document_id_result(),
        FunctionRisk::Mutating,
        vec![ConsentScope::Once],
    )
    .required_capabilities(vec!["consent.exact-target".into()]);
    let insert = FunctionSpec::new(
        "insert_text",
        enzui_core::localization::text("text-insert-text-62a09d"),
        enzui_core::localization::text("text-inserts-text-at-the-caret-of-the-4827d2"),
        object_schema(
            json!({"document_id":{"type":"string","maxLength":256},"text": {"type": "string", "maxLength": INSERT_TEXT_BYTES}}),
            &["document_id", "text"],
        ),
        object_schema(
            json!({
                "document_id": {"type": "string"},
                "inserted_bytes": {"type": "integer"}
            }),
            &["document_id", "inserted_bytes"],
        ),
        FunctionRisk::Mutating,
        vec![ConsentScope::Once],
    );
    let append = FunctionSpec::new(
        "append_text",
        "Append text",
        "Appends text to the end of the active document (identified by document_id from list_documents or new_document).",
        object_schema(
            json!({"document_id":{"type":"string","maxLength":256},"text": {"type": "string", "maxLength": INSERT_TEXT_BYTES}}),
            &["document_id", "text"],
        ),
        object_schema(
            json!({
                "document_id": {"type": "string"},
                "appended_bytes": {"type": "integer"}
            }),
            &["document_id", "appended_bytes"],
        ),
        FunctionRisk::Mutating,
        vec![ConsentScope::Once],
    );
    let mut registry = AppFunctionRegistry::from_functions(vec![
        AppFunction::new(list, |_| CenterCall::ListDocuments).expect("list_documents spec"),
        AppFunction::typed(read, |args: DocumentArgs| CenterCall::ReadDocument {
            document_id: args.document_id,
        })
        .expect("read_document spec"),
        AppFunction::new(new_document, |_| CenterCall::NewDocument).expect("new_document spec"),
        AppFunction::typed(switch, |args: DocumentArgs| CenterCall::SwitchDocument {
            document_id: args.document_id,
        })
        .expect("switch_document spec"),
        AppFunction::typed(insert, |args: InsertArgs| CenterCall::InsertText {
            document_id: args.document_id,
            text: args.text,
        })
        .expect("insert_text spec"),
        AppFunction::typed(append, |args: InsertArgs| CenterCall::AppendText {
            document_id: args.document_id,
            text: args.text,
        })
        .expect("append_text spec"),
    ])
    .expect("the text registry is valid");
    registry
        .describe_subjects(
            &["switch_document", "insert_text", "append_text"],
            CenterCall::Describe,
        )
        .expect("approval subjects");
    registry
}

pub(crate) fn metadata() -> AppMetadata {
    crate::i18n::for_locales(vec![enzui_core::localization::Locale::default()])
        .scope(localized_metadata)
}

fn localized_metadata() -> AppMetadata {
    AppMetadata {
        id: CENTER_APP_ID.into(),
        name: enzui_core::localization::text("text-text-71988c"),
        description: enzui_core::localization::text("text-plain-text-and-code-editor-68d8bc"),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

fn text_prefix(tab: &model::Tab, limit: usize) -> (String, bool) {
    let document = tab.document();
    let end = limit.min(document.len());
    let mut text = String::with_capacity(end);
    document.for_each_chunk_in(0..end, |chunk| text.push_str(chunk));
    while !text.is_char_boundary(text.len()) {
        text.pop();
    }
    (text, end < document.len())
}

impl TextApp {
    pub(crate) fn start_center(&mut self) {
        let Some(provision) = CenterProvision::discover(CENTER_APP_ID) else {
            return;
        };
        match CenterHost::spawn(provision, metadata(), registry()) {
            Ok(host) => self.center = Some(host),
            Err(error) => eprintln!("enzim-text: center connector disabled: {error}"),
        }
    }

    pub(crate) fn center_subscription(&self) -> Subscription<Message> {
        self.center
            .as_ref()
            .map_or_else(Subscription::none, |host| {
                host.subscription(Message::Center)
            })
    }

    pub(crate) fn shutdown_center(&mut self) {
        if let Some(host) = self.center.take() {
            host.shutdown();
        }
    }

    pub(crate) fn center_event(&mut self, event: ConnectorEvent) -> Task<Message> {
        let Some(host) = self.center.as_mut() else {
            return Task::none();
        };
        let CenterTurn::Call(call, request) = host.receive_with_ends(event).turn else {
            return Task::none();
        };
        if !host.is_live(&call) {
            return Task::none();
        }
        let (task, outcome) = match call.confirm(|| self.subject(&request)) {
            Ok(()) => self.apply_center_call(request),
            Err(failure) => (Task::none(), Err(failure)),
        };
        if let Some(host) = self.center.as_mut() {
            host.answer(call, outcome);
        }
        task
    }

    fn subject(&self, request: &CenterCall) -> Result<Subject, CenterFailure> {
        let (id, inserts) = match request {
            CenterCall::SwitchDocument { document_id } => (document_id, None),
            CenterCall::InsertText { document_id, .. } => (document_id, Some(true)),
            CenterCall::AppendText { document_id, .. } => (document_id, Some(false)),
            _ => return Err(CenterFailure::new("not_found", "no such item")),
        };
        let tab = self.center_document(id)?;
        if inserts.is_some()
            && (tab.id != self.model.active_tab_id || !tab.supports(large_doc::Capability::Edit))
        {
            return Err(CenterFailure::new(
                "unavailable",
                "The document cannot be changed now.",
            ));
        }
        let content = inserts.map(|_| tab.snapshot_version());
        let selection = (inserts == Some(true))
            .then(|| (tab.selection_stats_key(), tab.virtual_selection_range()));
        let mut subject = Subject::new(format!("{:?}", (id, content, selection)))
            .quote(SubjectLabel::Document, tab.title());
        if let Some(folder) = tab.file_path.as_ref().and_then(|path| path.parent()) {
            subject = subject.quote(SubjectLabel::Folder, folder.to_string_lossy());
        }
        if inserts == Some(true)
            && let Some(selected) = tab.selected_text()
        {
            subject = subject.quote(SubjectLabel::Replaces, selected);
        }
        // The text to add is in the arguments only.
        Ok(if inserts.is_some() {
            subject.partial()
        } else {
            subject.row(
                SubjectLabel::Opens,
                enzui_core::localization::text("text-agent-switches-document"),
            )
        })
    }

    fn center_document(&self, id: &str) -> Result<&model::Tab, CenterFailure> {
        self.model
            .tabs
            .iter()
            .find(|tab| document_id(tab) == id)
            .ok_or_else(|| {
                CenterFailure::new(
                    "not_found",
                    enzui_core::localization::text("text-64482cc53371"),
                )
            })
    }

    fn apply_center_call(&mut self, request: CenterCall) -> (Task<Message>, CenterOutcome) {
        match request {
            CenterCall::Describe(call) => (
                Task::none(),
                self.subject(&call).map(|subject| subject.answer()),
            ),
            CenterCall::ListDocuments => {
                let documents: Vec<Value> = self
                    .model
                    .tabs
                    .iter()
                    .map(|tab| {
                        json!({
                            "document_id": document_id(tab),
                            "title": tab.title(),
                            "dirty": tab.dirty,
                            "active": tab.id == self.model.active_tab_id,
                        })
                    })
                    .collect();
                (Task::none(), Ok(json!({ "documents": documents })))
            }
            CenterCall::ReadDocument { document_id: id } => {
                let outcome = self.center_document(&id).map(|tab| {
                    let (text, truncated) = text_prefix(tab, READ_TEXT_BYTES);
                    json!({
                        "document_id": document_id(tab),
                        "title": tab.title(),
                        "text": text,
                        "truncated": truncated,
                    })
                });
                (Task::none(), outcome)
            }
            CenterCall::NewDocument => {
                let before: Vec<String> = self.model.tabs.iter().map(|t| t.id.clone()).collect();
                let task = self.update(Message::NewTab);
                let opened = self
                    .model
                    .tabs
                    .iter()
                    .find(|tab| !before.contains(&tab.id))
                    .map(document_id);
                let outcome = opened
                    .map(|document_id| json!({ "document_id": document_id }))
                    .ok_or_else(|| {
                        CenterFailure::new(
                            "unavailable",
                            enzui_core::localization::text("text-6b99dd587216"),
                        )
                    });
                (task, outcome)
            }
            CenterCall::SwitchDocument { document_id } => {
                let tab_id = match self.center_document(&document_id) {
                    Ok(tab) => tab.id.clone(),
                    Err(failure) => return (Task::none(), Err(failure)),
                };
                let task = self.update(Message::SwitchTab(tab_id.clone()));
                let outcome = if self.model.active_tab_id == tab_id {
                    Ok(json!({ "document_id": document_id }))
                } else {
                    Err(CenterFailure::new(
                        "unavailable",
                        enzui_core::localization::text("text-7d1d4661bf01"),
                    ))
                };
                (task, outcome)
            }
            CenterCall::InsertText {
                document_id: target,
                text,
            } => {
                if document_id(self.model.active_tab()) != target {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "document_changed",
                            "The active document changed. Review the destination again.",
                        )),
                    );
                }
                if text.len() > INSERT_TEXT_BYTES {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "invalid_arguments",
                            enzui_core::localization::text("text-6dd298fb20a8"),
                        )),
                    );
                }
                let tab = self.model.active_tab();
                if !tab.supports(large_doc::Capability::Edit) {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "read_only",
                            enzui_core::localization::text("text-1408fd0f3303"),
                        )),
                    );
                }
                let document_id = target;
                if text.is_empty() {
                    return (
                        Task::none(),
                        Ok(json!({ "document_id": document_id, "inserted_bytes": 0 })),
                    );
                }
                let (before, version) = (tab.document().len(), tab.snapshot_version());
                let replaced = tab.selected_text().map_or(0, |text| text.len());
                let task = self.update(Message::EditorAction(text_editor::Action::Edit(
                    text_editor::Edit::Paste(Arc::new(text)),
                )));
                let tab = self.model.active_tab();
                let outcome = if self::document_id(tab) == document_id
                    && tab.snapshot_version() != version
                {
                    Ok(json!({
                        "document_id": document_id,
                        "inserted_bytes": (tab.document().len() + replaced).saturating_sub(before),
                    }))
                } else {
                    Err(CenterFailure::new(
                        "unavailable",
                        enzui_core::localization::text("text-49a3e4d3bd79"),
                    ))
                };
                (task, outcome)
            }
            CenterCall::AppendText {
                document_id: target,
                text,
            } => {
                if document_id(self.model.active_tab()) != target {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "document_changed",
                            "The active document changed. Review the destination again.",
                        )),
                    );
                }
                if text.len() > INSERT_TEXT_BYTES {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "invalid_arguments",
                            enzui_core::localization::text("text-6dd298fb20a8"),
                        )),
                    );
                }
                let tab = self.model.active_tab();
                if !tab.supports(large_doc::Capability::Edit) {
                    return (
                        Task::none(),
                        Err(CenterFailure::new(
                            "read_only",
                            enzui_core::localization::text("text-1408fd0f3303"),
                        )),
                    );
                }
                let document_id = target;
                if text.is_empty() {
                    return (
                        Task::none(),
                        Ok(json!({ "document_id": document_id, "appended_bytes": 0 })),
                    );
                }
                let before = tab.document().len();
                let end = || {
                    Message::EditorAction(text_editor::Action::Move(
                        text_editor::Motion::DocumentEnd,
                    ))
                };
                // The first move only leaves a selection, at the end of it.
                let leave = if tab.has_selection() {
                    self.update(end())
                } else {
                    Task::none()
                };
                let t1 = self.update(end());
                let t2 = self.update(Message::EditorAction(text_editor::Action::Edit(
                    text_editor::Edit::Paste(Arc::new(text)),
                )));
                let tab = self.model.active_tab();
                let outcome =
                    if self::document_id(tab) == document_id && tab.document().len() > before {
                        Ok(json!({
                            "document_id": document_id,
                            "appended_bytes": tab.document().len() - before,
                        }))
                    } else {
                        Err(CenterFailure::new(
                            "unavailable",
                            enzui_core::localization::text("text-49a3e4d3bd79"),
                        ))
                    };
                (Task::batch([leave, t1, t2]), outcome)
            }
        }
    }
}

#[test]
fn edits_and_reads_require_explicit_document_identity() {
    assert!(serde_json::from_value::<InsertArgs>(json!({"text":"test"})).is_err());
    assert!(serde_json::from_value::<DocumentArgs>(json!({})).is_err());
    let reg = registry();
    let append = reg
        .descriptor("append_text")
        .expect("append_text registered");
    assert_eq!(append.risk, FunctionRisk::Mutating);
    assert_eq!(append.allowed_consent, vec![ConsentScope::Once]);
    assert!(append.input_schema.get("oneOf").is_none());
}

#[test]
fn a_text_change_names_its_document_and_keeps_the_text_visible() {
    crate::test_fixture::with_locale(|| {
        let mut app = TextApp::for_test();
        app.model.active_tab_mut().file_path = Some("/home/test/Notes/plan.txt".into());
        let append = CenterCall::AppendText {
            document_id: document_id(app.model.active_tab()),
            text: "more".into(),
        };
        let asked = app.subject(&append).unwrap().answer();
        assert_eq!(asked["rows"][0]["value"], "plan.txt");
        assert_eq!(asked["rows"][1]["value"], "/home/test/Notes");
        assert_eq!(asked["complete"], false);

        let _ = app.update(Message::EditorAction(text_editor::Action::Edit(
            text_editor::Edit::Paste(Arc::new("one two".to_owned())),
        )));
        let insert = CenterCall::InsertText {
            document_id: document_id(app.model.active_tab()),
            text: "more".into(),
        };
        let before = app.subject(&insert).unwrap();
        for _ in 0..3 {
            let _ = app.update(Message::EditorAction(text_editor::Action::Select(
                text_editor::Motion::Left,
            )));
        }
        let selected = app.subject(&insert).unwrap();
        assert_ne!(before.version(), selected.version());
        assert_eq!(selected.answer()["rows"][2]["label"], "replaces");
        assert_eq!(selected.answer()["rows"][2]["value"], "two");
        for _ in 0..4 {
            let _ = app.update(Message::EditorAction(text_editor::Action::Move(
                text_editor::Motion::Left,
            )));
        }
        let _ = app.update(Message::EditorAction(text_editor::Action::Select(
            text_editor::Motion::Home,
        )));
        let append_call = CenterCall::AppendText {
            document_id: document_id(app.model.active_tab()),
            text: "more".into(),
        };
        app.apply_center_call(append_call).1.unwrap();
        assert_eq!(text_prefix(app.model.active_tab(), 100).0, "one twomore");

        app.model.active_tab_mut().file_path = Some("/home/test/Other/plan.txt".into());
        assert_eq!(app.subject(&append).unwrap_err().code, "not_found");
    });
}
