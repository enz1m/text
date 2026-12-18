use super::*;
use iced::widget::text_editor::{Action, Edit, Motion};

fn edit(app: &mut TextApp, action: Action) {
    let _ = app.update(Message::EditorAction(action));
}

#[test]
fn bounded_edits_refuse_overlong_joins_without_changing_bytes_or_history() {
    crate::test_fixture::with_locale(|| {
        use enzui_core::editable_text_viewport::EditableTextViewportPolicy;
        let paragraph = "é".repeat(1536);
        let original = format!("{paragraph}\n{paragraph}\n");
        for cut in [false, true] {
            let mut app = TextApp::for_test();
            app.model
                .active_tab_mut()
                .install_viewport_buffer_with_policy(
                    original.clone(),
                    EditableTextViewportPolicy {
                        max_line_bytes: 4096,
                        ..Default::default()
                    },
                );
            app.model.active_tab_mut().reveal_document_line(1);
            if cut {
                edit(&mut app, Action::Select(Motion::Left));
                let _ = app.update(Message::VirtualCut);
            } else {
                edit(&mut app, Action::Edit(Edit::Backspace));
            }
            assert_eq!(app.model.active_tab().snapshot(), original);
            assert_eq!(app.model.active_tab().content.text(), original);
            assert_eq!(app.model.active_tab().virtual_history_depth(), Some((0, 0)));
            assert!(!app.model.active_tab().dirty);
            assert!(app.picker.failure.is_some());
            edit(&mut app, Action::Move(Motion::Right));
            edit(&mut app, Action::Edit(Edit::Insert('Z')));
            let changed = app.model.active_tab().snapshot();
            assert_eq!(changed.len(), original.len() + 1);
            assert_eq!(changed.replace('Z', ""), original);
            assert!(app.model.active_tab().dirty);
        }
    });
}
