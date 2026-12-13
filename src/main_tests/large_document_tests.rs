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
