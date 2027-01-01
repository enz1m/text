use super::*;
use crate::test_support::TempDir;

fn dirty(app: &mut TextApp, text: &str) {
    app.model.active_tab_mut().set_snapshot(text);
    app.model.active_tab_mut().dirty = true;
}

fn finish(app: &mut TextApp, task: Task<Message>) -> usize {
    let (closes, exits) = crate::task_driver::drive_tasks(app, task);
    let mut destroyed = closes.len() + exits;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while destroyed == 0 && app.close_drain.is_some() {
        assert!(std::time::Instant::now() < deadline);
        let task = app.update(Message::CloseDrainTick);
        let (closes, exits) = crate::task_driver::drive_tasks(app, task);
        destroyed += closes.len() + exits;
        std::thread::yield_now();
    }
    destroyed
}

#[test]
fn cancelling_close_keeps_edits_and_save_all_reaches_each_dirty_document() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let paths = [dir.write("one", b"old one"), dir.write("two", b"old two")];
        let mut app = TextApp::for_test();
        for path in &paths {
            assert!(app.open_path(path));
            dirty(&mut app, "Grüße 日本語\n");
        }
        let window = iced::window::Id::unique();
        let request = classify_event(
            iced::Event::Window(iced::window::Event::CloseRequested),
            iced::event::Status::Ignored,
            window,
        )
        .unwrap();
        let task = app.update(request);
        assert_eq!(finish(&mut app, task), 0);
        let _ = app.update(Message::WindowCloseCancel);
        assert!(app.model.tabs.iter().filter(|t| t.dirty).count() == 2);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"old one");
        let task = app.update(Message::CloseRequested(
            enzui_core::close_guard::CloseRequest::for_window(window),
        ));
        assert_eq!(finish(&mut app, task), 0);
        let task = app.update(Message::WindowCloseSaveAll);
        assert!(finish(&mut app, task) > 0);
        assert!(app.model.tabs.iter().all(|t| !t.dirty));
        for path in paths {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "Grüße 日本語\n");
        }
    });
}

#[test]
fn failed_save_all_keeps_the_window_and_every_unsaved_document() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let mut app = TextApp::for_test();
        let first = app.model.active_tab_mut();
        first.file_path = Some(dir.0.join("missing/one"));
        first.set_snapshot("first draft");
        first.dirty = true;
        let later_path = dir.write("later", b"precious");
        let mut later = Tab::with_text(app.model.fresh_tab_id(), "later draft");
        later.file_path = Some(later_path.clone());
        later.dirty = true;
        app.model.add_tab(later);
        let window = iced::window::Id::unique();
        let task = app.update(Message::CloseRequested(
            enzui_core::close_guard::CloseRequest::for_window(window),
        ));
        assert_eq!(finish(&mut app, task), 0);
        let task = app.update(Message::WindowCloseSaveAll);
        assert_eq!(finish(&mut app, task), 0);
        assert!(app.model.tabs.iter().all(|t| t.dirty));
        assert!(app.picker.failure.is_some());
        assert_eq!(std::fs::read(later_path).unwrap(), b"precious");
    });
}

#[test]
fn failed_or_uncertain_publication_never_marks_a_document_saved() {
    crate::test_fixture::with_locale(|| {
        for published in [false, true] {
            let dir = TempDir::new();
            let path = dir.write("precious", b"old");
            let mut app = TextApp::for_test();
            assert!(app.open_path(&path));
            dirty(&mut app, "complete new bytes");
            if published {
                crate::atomic_save::fault::arm_published_failure();
            } else {
                crate::atomic_save::fault::arm();
            }
            let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                if published {
                    "complete new bytes"
                } else {
                    "old"
                }
            );
            assert!(app.model.active_tab().dirty);
            assert_eq!(app.model.active_tab().snapshot(), "complete new bytes");
            assert!(app.picker.failure.is_some());
        }
    });
}

#[test]
fn save_as_cancel_and_rebind_preserve_unicode_endings_and_original_bytes() {
    crate::test_fixture::with_locale(|| {
        use crate::line_ending::LineEnding;
        use crate::picker::tests::ScriptedBackend;
        use enzui_widgets::file_chooser::PortalResponse;
        for (ending, encoded) in [
            (LineEnding::Lf, "é\n日本語\n"),
            (LineEnding::Crlf, "é\r\n日本語\r\n"),
            (LineEnding::Cr, "é\r日本語\r"),
        ] {
            let dir = TempDir::new();
            let original = dir.write("original", b"original disk bytes");
            let target = dir.0.join("new.txt");
            let mut app = TextApp::for_test();
            assert!(app.open_path(&original));
            dirty(&mut app, "é\n日本語\n");
            app.model.active_tab_mut().line_ending = ending;
            for response in [PortalResponse::Cancelled, PortalResponse::Success] {
                app.picker = picker::Picker::with_backend(Box::new(ScriptedBackend::replying(
                    response,
                    vec![format!("file://{}", target.display())],
                )));
                let _ = app.update(Message::SaveFileAs);
                let _ = crate::task_driver::update_driven(&mut app, Message::PickerTick);
                assert_eq!(std::fs::read(&original).unwrap(), b"original disk bytes");
                assert!(app.picker.failure.is_none());
                if response == PortalResponse::Cancelled {
                    assert!(app.model.active_tab().dirty);
                    assert!(!target.exists());
                    assert_eq!(app.model.active_tab().file_path.as_ref(), Some(&original));
                }
            }
            assert_eq!(app.model.active_tab().file_path.as_ref(), Some(&target));
            assert!(!app.model.active_tab().dirty);
            assert_eq!(std::fs::read(&target).unwrap(), encoded.as_bytes());
            dirty(&mut app, "next");
            let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
            assert_eq!(std::fs::read(target).unwrap(), b"next");
            assert_eq!(std::fs::read(original).unwrap(), b"original disk bytes");
        }
    });
}

#[test]
fn external_replacement_is_not_overwritten_and_symlink_saves_keep_the_link() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let real = dir.write("real", b"original");
        let link = dir.0.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut app = TextApp::for_test();
        assert!(app.open_path(&link));
        dirty(&mut app, "through link");
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(!app.model.active_tab().dirty);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "through link");
        dirty(&mut app, "unsaved draft");
        std::fs::write(&real, "external replacement").unwrap();
        app.model.active_tab_mut().externally_changed = true;
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(app.model.active_tab().dirty);
        assert_eq!(app.model.active_tab().snapshot(), "unsaved draft");
        assert_eq!(
            std::fs::read_to_string(real).unwrap(),
            "external replacement"
        );
    });
}

#[test]
fn a_save_before_the_watch_poll_keeps_external_revisions_until_acknowledged() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("note", b"loaded revision");
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));
        let refused = |app: &mut TextApp, draft: &str, on_disk: Option<&str>| {
            app.picker.failure = None;
            let _ = crate::task_driver::update_driven(app, Message::SaveFile);
            let tab = app.model.active_tab();
            assert!(tab.dirty && tab.externally_changed);
            assert_eq!(tab.snapshot(), draft);
            assert!(app.picker.failure.is_some());
            assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), on_disk);
        };

        dirty(&mut app, "draft one");
        let replacement = dir.write("replacement", b"replaced by another program");
        std::fs::rename(&replacement, &path).unwrap();
        refused(&mut app, "draft one", Some("replaced by another program"));
        refused(&mut app, "draft one", Some("replaced by another program"));
        let _ = crate::task_driver::update_driven(&mut app, Message::FileWatchDismiss);
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(!app.model.active_tab().dirty);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "draft one");

        dirty(&mut app, "draft two");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, b", then appended in place").unwrap();
        drop(file);
        refused(
            &mut app,
            "draft two",
            Some("draft one, then appended in place"),
        );
        let _ = crate::task_driver::update_driven(&mut app, Message::FileWatchDismiss);

        std::fs::remove_file(&path).unwrap();
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(app.model.active_tab().dirty && app.picker.failure.is_some());
        assert!(!path.exists());
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(!app.model.active_tab().dirty);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "draft two");
    });
}

#[test]
fn a_deleted_file_leaves_unsaved_text_until_it_is_saved_or_returns() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("note", b"only copy");
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));
        let probe = |app: &mut TextApp| {
            let tab = app.model.active_tab();
            let probe = tab.watcher.as_ref().unwrap().prepare_probe().execute();
            let id = tab.id.clone();
            app.observe_probe(&id, probe);
        };

        std::fs::remove_file(&path).unwrap();
        probe(&mut app);
        assert!(app.model.active_tab().dirty && !app.model.active_tab().externally_changed);

        std::fs::write(&path, "back").unwrap();
        probe(&mut app);
        assert!(!app.model.active_tab().dirty && app.model.active_tab().externally_changed);

        std::fs::remove_file(&path).unwrap();
        probe(&mut app);
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert!(!app.model.active_tab().dirty);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "only copy");
    });
}

#[test]
fn opening_and_saving_keeps_uniform_line_endings_byte_exact() {
    crate::test_fixture::with_locale(|| {
        let exact: [&[u8]; 6] = [
            "café\r\n日\r\nlast".as_bytes(),
            b"\r\n\r\na\r\n\r\n",
            b"a\rb\r\r",
            b"lone\rcr",
            b"a\nb\n\nc",
            b"\xef\xbb\xbfbom\r\nline\r\n",
        ];
        for source in exact {
            let dir = TempDir::new();
            let path = dir.write("doc.txt", source);
            let mut app = TextApp::for_test();
            assert!(app.open_path(&path));
            let snapshot = app.model.active_tab().snapshot();
            assert!(!snapshot.contains('\r'));
            dirty(&mut app, &snapshot);
            let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
            assert!(!app.model.active_tab().dirty);
            assert_eq!(std::fs::read(&path).unwrap(), source);
        }
    });
}

#[test]
fn saving_mixed_line_endings_keeps_the_most_frequent_one() {
    crate::test_fixture::with_locale(|| {
        let cases: [(&[u8], &[u8], &str); 3] = [
            (
                b"a\r\nb\r\nc\nd\r\n",
                b"a\r\nb\r\nc\r\nd\r\n",
                "CRLF (Windows)",
            ),
            (b"a\nb\r\nc\nd", b"a\nb\nc\nd", "LF (Unix)"),
            (b"a\r\nb\nc\rd\n\re", b"a\nb\nc\nd\ne", "LF (Unix)"),
        ];
        for (source, saved, ending) in cases {
            let dir = TempDir::new();
            let path = dir.write("doc.txt", source);
            let mut app = TextApp::for_test();
            assert!(app.open_path(&path));
            let label = app.model.active_tab().line_ending_label();
            assert!(label.starts_with("Mixed"), "{label}");
            assert!(label.contains(ending), "{label}");
            let snapshot = app.model.active_tab().snapshot();
            dirty(&mut app, &snapshot);
            let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
            assert!(!app.model.active_tab().dirty);
            assert_eq!(std::fs::read(&path).unwrap(), saved);
            let label = app.model.active_tab().line_ending_label();
            assert!(!label.contains("Mixed"), "{label}");
        }
    });
}

#[test]
fn tab_close_confirm_save_writes_file_and_closes_tab_and_cancel_keeps_it() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("note.txt", b"before");
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));
        let tab_id = app.model.active_tab_id.clone();
        app.model.active_tab_mut().set_snapshot("after");
        app.model.active_tab_mut().dirty = true;

        assert!(!app.model.request_close(&tab_id));
        assert_eq!(app.model.pending_close.as_deref(), Some(tab_id.as_str()));

        // Cancel leaves the tab open and untouched on disk.
        let _ = app.update(Message::CloseConfirmEvent(SaveChangesEvent::Action(
            SaveChangesAction::Cancel,
        )));
        assert!(app.model.pending_close.is_none());
        assert!(app.model.tabs.iter().any(|t| t.id == tab_id));
        assert_eq!(std::fs::read(&path).unwrap(), b"before");

        // Save writes the file and closes the tab once streaming save completes.
        assert!(!app.model.request_close(&tab_id));
        let task = app.update(Message::CloseConfirmEvent(SaveChangesEvent::Action(
            SaveChangesAction::SaveAll,
        )));
        let _ = finish(&mut app, task);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
        assert!(!app.model.tabs.iter().any(|t| t.id == tab_id));
    });
}

#[test]
fn a_format_chosen_while_a_save_runs_is_still_unsaved_afterwards() {
    use crate::line_ending::LineEnding;
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("notes.txt", b"one\ntwo\n");
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));
        dirty(&mut app, "one\ntwo\nthree\n");
        let saving = app.update(Message::SaveFile);
        let _ = app.update(Message::ToggleLineEndingMenu);
        let _ = app.update(Message::DismissPopovers);
        assert_eq!(app.model.active_tab().line_ending, LineEnding::Lf);
        let _ = app.update(Message::ToggleLineEndingMenu);
        let _ = app.update(Message::SetLineEnding(LineEnding::Crlf));
        assert!(app.model.document_menu.is_none());
        finish(&mut app, saving);
        assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\nthree\n");
        let tab = app.model.active_tab();
        assert!(tab.dirty);
        assert_eq!(tab.detected_line_ending, LineEnding::Lf);
        let saving = app.update(Message::SaveFile);
        finish(&mut app, saving);
        assert!(!app.model.active_tab().dirty);
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\ntwo\r\nthree\r\n");
    });
}
