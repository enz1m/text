use super::*;
use crate::model::Model;
use crate::recovery::{CaretMeta, DiskFingerprint, RecoveryRecord, RecoveryStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "text-app-recovery-wire-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("sandbox");
    dir
}

fn enabled_app(dir: &Path) -> TextApp {
    let mut app = TextApp::for_test();
    let (_records, store, _origin) = RecoveryStore::open(dir.join("recovery.json"));
    app.recovery_store = store;

    app.recovery_gen = app.recovery_store.published_generation();
    app
}

fn dirty_active(app: &mut TextApp, text: &str) -> (String, u64) {
    let tab = app.model.active_tab_mut();
    tab.set_snapshot(text);
    tab.dirty = true;
    tab.loading = false;
    (tab.id.clone(), tab.snapshot_version())
}

#[test]
fn discard_retires_recovery_on_disk_and_survives_a_stale_completion() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("discard");
        let mut app = enabled_app(&dir);
        let (id, rev) = dirty_active(&mut app, "abandon me");
        app.recovery_published.insert(id.clone(), rev);

        let rec = RecoveryRecord::new(id.as_str(), "abandon me".to_owned());
        let snap = crate::recovery::RecoverySnapshot::from_records(vec![rec]);
        assert!(app.recovery_store.publish(1, snap).committed());

        app.recovery_gen = app.recovery_store.published_generation();
        let (before, _s, _o) = RecoveryStore::open(dir.join("recovery.json"));
        assert!(!before.is_empty());

        let window = iced::window::Id::unique();
        let task = app.begin_recovery_discard(window);
        let generation = pending_gen(&app);
        assert!(app.recovery_published.contains_key(&id));

        // The discard has already submitted its worker. Drive its actual
        // completion so the test does not race a second writer for this generation.
        let _ = crate::task_driver::drive_tasks(&mut app, task);
        assert_eq!(app.recovery_store.published_generation(), generation);
        assert!(app.recovery_discard.is_none());
        assert!(app.recovery_published.is_empty());

        let (after, _store, _origin) = RecoveryStore::open(dir.join("recovery.json"));
        assert!(after.is_empty());

        let _ = app.update(Message::RecoveryWritten {
            generation: 0,
            result: Ok(true),
        });
        assert!(!app.recovery_published.contains_key(&id));
    });
}

#[test]
fn boot_restores_an_untitled_buffer_with_its_selection() {
    crate::test_fixture::with_locale(|| {
        let mut model = Model::default();
        let before = model.tabs.len();
        let caret = CaretMeta {
            cursor_line: 0,
            cursor_column: 5,
            selection_line: Some(0),
            selection_column: Some(0),
            scroll_offset: 12.0,
        };
        let rec = RecoveryRecord::new("draft-1", "hello world".to_owned()).with_caret(caret);

        let report = restore_recovered_buffers(&mut model, vec![rec]);
        assert_eq!(report.restored, 1);
        assert_eq!(model.tabs.len(), before + 1);

        let tab = model.tabs.last().expect("restored tab");
        assert!(tab.dirty);
        let cursor = tab.content.cursor();
        assert_eq!(cursor.position.line, 0);
        assert_eq!(cursor.position.index, 5);
        assert!(cursor.selection.is_some());
    });
}

#[test]
fn a_disk_changed_path_is_a_conflict() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("conflict");
        let real = dir.join("live.txt");
        std::fs::write(&real, "disk changed after the crash").expect("write");
        let stale = DiskFingerprint {
            dev: 1,
            ino: 2,
            mtime_secs: 1,
            mtime_nsec: 0,
            len: 1,
        };
        let mut model = Model::default();
        let rec = RecoveryRecord::new("c-id", "recovered".to_owned())
            .with_path(Some(real.clone()), Some(stale));

        let report = restore_recovered_buffers(&mut model, vec![rec]);
        assert_eq!(report.conflicts.len(), 1);
        let tab = model
            .tabs
            .iter()
            .find(|t| t.file_path.as_deref() == Some(real.as_path()))
            .expect("restored tab");
        assert!(tab.externally_changed);
        assert!(tab.dirty);
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            "disk changed after the crash"
        );
    });
}

use crate::RecoveryDiscard;
use enzui_widgets::save_changes_dialog::{SaveChangesAction, SaveChangesEvent};

fn pending_gen(app: &TextApp) -> u64 {
    match app.recovery_discard {
        Some(RecoveryDiscard::Pending { generation, .. }) => generation,
        other => panic!("expected a pending discard, saw {other:?}"),
    }
}

#[test]
fn a_failed_tombstone_keeps_open_and_retry_settles() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("discard-fail");
        let mut app = enabled_app(&dir);
        let (id, rev) = dirty_active(&mut app, "keep me");
        app.recovery_published.insert(id.clone(), rev);

        let window = iced::window::Id::unique();
        let _ = app.begin_recovery_discard(window);
        let gen1 = pending_gen(&app);

        let _ = app.update(Message::RecoveryDiscardSettled {
            generation: gen1,
            result: Ok(false),
        });
        assert!(matches!(
            app.recovery_discard,
            Some(RecoveryDiscard::Failed { .. })
        ));
        assert!(app.a_dialog_is_open());
        assert!(app.recovery_published.contains_key(&id));

        let _ = app.update(Message::RecoveryDiscardEvent(SaveChangesEvent::Action(
            SaveChangesAction::SaveAll,
        )));
        let gen2 = pending_gen(&app);
        assert!(gen2 > gen1);

        let _ = app.update(Message::RecoveryDiscardSettled {
            generation: gen2,
            result: Ok(true),
        });
        assert!(app.recovery_discard.is_none());
        assert!(app.recovery_published.is_empty());
    });
}

#[test]
fn recovered_large_buffer_restores_into_viewport_editor_and_warns_above_cap() {
    crate::test_fixture::with_locale(|| {
        let line = format!("{}\n", "x".repeat(127));
        let lines_needed =
            (crate::recovery::INLINE_RECOVERY_CONTENT_BYTES + 128 * 1024) / line.len() + 1;
        let big_text = line.repeat(lines_needed);
        assert!(
            big_text.len() > crate::recovery::INLINE_RECOVERY_CONTENT_BYTES,
            "fixture must exceed 8 MiB"
        );
        let mut model = Model::default();
        let rec = RecoveryRecord::new("large-tab", big_text.clone());
        let report = restore_recovered_buffers(&mut model, vec![rec]);
        assert_eq!(report.restored, 1, "large recovered buffer must restore");
        let tab = model
            .tabs
            .iter()
            .find(|t| t.id == "large-tab")
            .expect("restored large tab");
        assert!(tab.dirty, "recovered tab must remain dirty");
        assert!(
            tab.uses_viewport_editor(),
            "buffers above the eager threshold must restore into the chunked viewport editor"
        );
        assert_eq!(
            tab.document().len(),
            big_text.len(),
            "recovered document length must match"
        );

        let dir = sandbox("over-cap-warning");
        let mut app = enabled_app(&dir);
        let over_cap_lines = (crate::recovery::MAX_RECOVERY_CONTENT_BYTES + 1024) / line.len() + 1;
        let over_cap = line.repeat(over_cap_lines);
        app.model.active_tab_mut().install_viewport_buffer(over_cap);
        app.model.active_tab_mut().dirty = true;
        let active = app.model.active_tab();
        assert!(
            TextApp::tab_exceeds_recovery_limit(active),
            "dirty buffer over 40 MiB must be flagged as exceeding recovery limit"
        );
        assert!(
            !TextApp::is_recoverable(active),
            "buffer over recovery cap must not loop as recovery debt"
        );
        assert!(
            app.view_notifications().is_some(),
            "over-cap buffer must surface a visible warning banner"
        );
        let dismissed_version = app.model.active_tab().snapshot_version();
        let _ = app.update(Message::DismissRecoveryLimitNotice);
        assert_eq!(
            app.recovery_limit_notice_dismissed
                .get(&app.model.active_tab().id),
            Some(&dismissed_version),
            "dismiss message must record dismissed snapshot version"
        );
        assert!(
            app.view_notifications().is_none(),
            "dismissed warning must stay hidden while buffer version is unchanged"
        );
    });
}

#[test]
fn dismissed_recovery_limit_warning_reappears_after_new_edit() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("over-cap-rearm");
        let mut app = enabled_app(&dir);
        let line = format!("{}\n", "y".repeat(127));
        let over_cap_lines = (crate::recovery::MAX_RECOVERY_CONTENT_BYTES + 1024) / line.len() + 1;
        let initial = line.repeat(over_cap_lines);
        app.model.active_tab_mut().install_viewport_buffer(initial);
        app.model.active_tab_mut().dirty = true;
        assert!(
            app.view_notifications().is_some(),
            "initial over-cap edit must show warning"
        );

        let _ = app.update(Message::DismissRecoveryLimitNotice);
        assert!(
            app.view_notifications().is_none(),
            "dismissing warning hides it for current content version"
        );

        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::EditorAction(iced::widget::text_editor::Action::Edit(
                iced::widget::text_editor::Edit::Insert('z'),
            )),
        );
        assert!(
            TextApp::tab_exceeds_recovery_limit(app.model.active_tab()),
            "edited buffer still exceeds recovery limit"
        );
        assert!(
            app.view_notifications().is_some(),
            "warning must reappear after a later content-changing edit"
        );
    });
}

#[test]
fn over_cap_dirty_tabs_prioritize_active_and_newest_edits_and_surface_warning() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("record-cap-wiring");
        let mut app = enabled_app(&dir);

        let _ = dirty_active(&mut app, "seed-0");
        for i in 1..crate::recovery::MAX_RECOVERY_RECORDS {
            let id = app.model.fresh_tab_id();
            let mut tab = crate::model::Tab::with_text(id, "");
            tab.set_snapshot(format!("seed-{i}"));
            tab.dirty = true;
            tab.loading = false;
            app.model.add_tab(tab);
        }
        assert_eq!(app.unprotected_recovery_tab_count(), 0);
        assert!(app.view_notifications().is_none());

        let line = format!("{}\n", "x".repeat(127));
        let lines_needed = (crate::recovery::INLINE_RECOVERY_CONTENT_BYTES + 2048) / line.len() + 1;
        let big_text = line.repeat(lines_needed);
        let active_id = app.model.fresh_tab_id();
        let mut active_tab = crate::model::Tab::new(active_id.clone());
        active_tab.install_viewport_buffer(big_text.clone());
        active_tab.dirty = true;
        active_tab.loading = false;
        app.model.add_tab(active_tab);

        assert_eq!(app.unprotected_recovery_tab_count(), 1);
        assert!(
            app.view_notifications().is_some(),
            "exceeding the recovery record cap must surface a visible warning"
        );
        assert!(app.recovery_has_debt());

        let task = app.publish_recovery();
        let _ = crate::task_driver::drive_tasks(&mut app, task);

        let (records, _, origin) = RecoveryStore::open(dir.join("recovery.json"));
        assert_eq!(origin, crate::recovery::Origin::Loaded { dropped: 0 });
        assert_eq!(records.len(), crate::recovery::MAX_RECOVERY_RECORDS);
        assert_eq!(
            records
                .iter()
                .find(|r| r.document_id == active_id)
                .expect("active large tab must be prioritized and persisted")
                .content,
            big_text
        );

        let _ = app.update(Message::DismissRecoveryCapNotice);
        assert!(
            app.view_notifications().is_none(),
            "dismissed cap warning stays hidden while state is unchanged"
        );

        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::EditorAction(iced::widget::text_editor::Action::Edit(
                iced::widget::text_editor::Edit::Insert('!'),
            )),
        );
        assert!(
            app.view_notifications().is_some(),
            "subsequent edit while over cap must re-arm the warning"
        );

        app.model.tabs[0].dirty = false;
        assert_eq!(app.unprotected_recovery_tab_count(), 0);
        assert!(
            app.view_notifications().is_none(),
            "saving or cleaning tabs back within the cap clears the warning"
        );
    });
}

#[test]
fn normal_edit_waits_for_recovery_debounce_instead_of_immediate_retry_tick() {
    crate::test_fixture::with_locale(|| {
        let dir = sandbox("debounce");
        let mut app = enabled_app(&dir);
        let _ = dirty_active(&mut app, "debounced edit");
        assert!(app.recovery_has_debt(), "dirty tab has recovery debt");
        assert!(
            !app.has_retryable_blocking_debt(),
            "normal edits must wait for RECOVERY_DEBOUNCE instead of triggering 100ms retry ticks"
        );
    });
}


#[test]
fn recovered_buffer_syncs_status_bar_caret_readout() {
    crate::test_fixture::with_locale(|| {
        let mut app = TextApp::for_test();
        let caret = CaretMeta {
            cursor_line: 1,
            cursor_column: 15,
            selection_line: None,
            selection_column: None,
            scroll_offset: 0.0,
        };
        let rec = RecoveryRecord::new("draft-2", "alpha foo beta\ngamma foo delta".to_owned())
            .with_caret(caret);
        let report = restore_recovered_buffers(&mut app.model, vec![rec]);
        assert_eq!(report.restored, 1);
        app.model.active_tab_id = app.model.tabs.last().expect("restored tab").id.clone();
        app.sync_cursor_readout();
        assert_eq!(app.model.cursor_line, 2);
        assert_eq!(app.model.cursor_col, 16);
    });
}
