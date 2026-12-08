use super::*;
use crate::test_support::TempDir;
use enzui_core::paged_text::PagedTextNavigation;

const LINES: u64 = 50_000;

fn fixture(dir: &TempDir) -> PathBuf {
    let text: String = (1..=LINES)
        .map(|i| {
            let word = if i == 42_424 { "Needle" } else { "hay" };
            format!("line {i:05} {word}\n")
        })
        .collect();
    dir.write("big.log", text.as_bytes())
}

fn open_large(path: &std::path::Path) -> TextApp {
    let mut app = TextApp::for_test();
    app.model.large_threshold = 64 * 1024;
    assert!(app.open_path(path), "opens");
    assert!(
        app.model.active_tab().buffer.large().is_some(),
        "the fixture is over the test threshold"
    );
    app
}

fn wait_until(app: &mut TextApp, mut done: impl FnMut(&TextApp) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done(app) {
        assert!(std::time::Instant::now() < deadline, "background scan settles");
        std::thread::sleep(std::time::Duration::from_millis(5));
        let _ = crate::task_driver::update_driven(app, Message::LargeScanTick);
        let _ = app.drain_paged_pages_for_test();
    }
}

fn visible_lines(app: &TextApp) -> Vec<(Option<u64>, String)> {
    let doc = app.model.active_tab().buffer.large().expect("paged");
    doc.viewport()
        .materialize_rows(doc.state(), doc.viewport().visible_rows)
        .visible_rows()
        .iter()
        .map(|row| (row.line_number, row.text.clone()))
        .collect()
}

fn counter(app: &TextApp) -> String {
    let doc = app.model.active_tab().buffer.large().expect("paged");
    doc.find_counter(&app.model.search.query)
        .replace(['\u{2068}', '\u{2069}'], "")
}

fn index_complete(app: &TextApp) -> bool {
    matches!(
        app.model
            .active_tab()
            .buffer
            .large()
            .and_then(large_doc::LargeDocument::index_status),
        Some(large_doc::IndexStatus::Complete(_))
    )
}

#[test]
fn go_to_line_and_document_end_reach_the_whole_paged_file() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = fixture(&dir);
        let mut app = open_large(&path);
        wait_until(&mut app, index_complete);

        let _ = app.update(Message::OpenGoto);
        app.model.goto_query = "40000".to_owned();
        let _ = crate::task_driver::update_driven(&mut app, Message::GotoSubmit);
        let _ = app.drain_paged_pages_for_test();
        let top = visible_lines(&app);
        assert_eq!(
            top.first(),
            Some(&(Some(40_000), "line 40000 hay".to_owned())),
            "Go to Line shows the line at the top with its number"
        );

        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::PagedNavigate(PagedTextNavigation::End),
        );
        let _ = app.drain_paged_pages_for_test();
        let tail = visible_lines(&app);
        assert_eq!(
            tail.last(),
            Some(&(Some(LINES), format!("line {LINES:05} hay"))),
            "Ctrl+End reaches the last line"
        );
    });
}

#[test]
fn find_streams_an_exact_count_and_jumps_to_the_match() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = fixture(&dir);
        let mut app = open_large(&path);
        let _ = crate::task_driver::update_driven(&mut app, Message::OpenFind);
        assert!(app.model.search.open, "Find opens on a paged document");
        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::FindQueryChanged("needle".to_owned()),
        );
        wait_until(&mut app, |app| {
            !app.model
                .active_tab()
                .buffer
                .large()
                .is_some_and(large_doc::LargeDocument::needs_poll)
        });
        assert_eq!(
            counter(&app),
            "1 of 1",
            "the case-insensitive count is exact once the scan ends"
        );
        assert!(
            visible_lines(&app)
                .iter()
                .any(|(line, text)| *line == Some(42_424) && text.ends_with("Needle")),
            "the view moved to the match"
        );
        let doc = app.model.active_tab().buffer.large().expect("paged");
        assert!(
            doc.match_marks().iter().any(|mark| mark.current),
            "the current match is highlighted"
        );

        let _ = crate::task_driver::update_driven(&mut app, Message::ToggleCaseSensitive);
        wait_until(&mut app, |app| {
            !app.model
                .active_tab()
                .buffer
                .large()
                .is_some_and(large_doc::LargeDocument::needs_poll)
        });
        assert_eq!(
            counter(&app),
            "No matches",
            "Match case applies to the streaming scan"
        );
    });
}

#[test]
fn edit_anyway_loads_the_large_file_into_the_editor() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = fixture(&dir);
        let mut app = open_large(&path);
        assert!(
            app.model
                .active_tab()
                .buffer
                .large()
                .is_some_and(large_doc::LargeDocument::can_edit_anyway),
            "only the size bound refused editing"
        );
        let _ = crate::task_driver::update_driven(&mut app, Message::LargeEditAnyway);
        let tab = app.model.active_tab();
        assert!(!tab.is_read_only(), "the tab is editable");
        assert_eq!(
            tab.document().len() as u64,
            std::fs::metadata(&path).expect("fixture").len(),
            "the whole file is in the buffer"
        );
    });
}

#[test]
fn edit_anyway_opens_a_line_over_the_shaping_limit() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let original = "x".repeat(1024 * 1024);
        let path = dir.write("long.txt", original.as_bytes());
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));
        assert!(matches!(
            app.model
                .active_tab()
                .buffer
                .large()
                .expect("paged")
                .reason(),
            large_doc::PagedReason::LineBytes
        ));

        let _ = crate::task_driver::update_driven(&mut app, Message::LargeEditAnyway);
        let tab = app.model.active_tab();
        assert!(!tab.is_read_only());
        assert_eq!(tab.document().len(), original.len());
    });
}

#[test]
fn paged_copy_writes_the_entire_selected_document() {
    use iced_test::runtime::{Action, clipboard};

    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let text = format!("{}\r\nThe end.", "é".repeat(70_000));
        let path = dir.write("long.txt", text.as_bytes());
        let mut app = TextApp::for_test();
        assert!(app.open_path(&path));

        let mut copied = None;
        let _ = app.update(Message::PagedSelectAll(true));
        let copy = app.update(Message::PagedCopy);
        crate::task_driver::drive_tasks_observing(&mut app, copy, |_, action| {
            if let Action::Clipboard(clipboard::Action::Write { content, channel }) = action {
                copied = Some(content);
                let _ = channel.send(Ok(()));
            }
        });
        assert_eq!(copied, Some(iced::clipboard::Content::Text(text)));
        assert!(app.model.active_tab().is_read_only());
    });
}
