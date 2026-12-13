use super::*;
use crate::test_support::TempDir;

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
