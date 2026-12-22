use super::*;
use crate::encoding::TextEncoding;
use crate::test_support::TempDir;

const LATIN1: &[u8] = b"caf\xe9 na\xefve \xfcber\n";

fn open(path: &std::path::Path) -> TextApp {
    let mut app = TextApp::for_test();
    assert!(app.open_path(path), "opens");
    app
}

fn text_of(app: &TextApp) -> String {
    app.model.active_tab().document().to_string()
}

#[test]
fn unrepresentable_characters_refuse_the_save_until_converted_to_utf8() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("latin1.txt", LATIN1);
        let mut app = open(&path);
        app.load_active_buffer("café → über\n");
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert_eq!(
            std::fs::read(&path).expect("file"),
            LATIN1,
            "nothing was written"
        );
        assert!(app.model.active_tab().dirty, "the edit is kept");
        let failure = app.picker.failure.clone().unwrap_or_default();
        assert!(
            failure.contains('→') && failure.contains("Windows-1252"),
            "the warning names a character and the encoding: {failure}"
        );

        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::SaveWithEncoding(TextEncoding::Utf8),
        );
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert_eq!(
            std::fs::read(&path).expect("saved"),
            "café → über\n".as_bytes(),
            "converted to UTF-8"
        );
    });
}

#[test]
fn automatic_legacy_decode_warns_and_preserves_original_bytes_on_save() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let original = b"caf\xc3\xa9 costs \x80\r\n";
        let path = dir.write("mixed.txt", original);
        let mut app = open(&path);
        assert!(app.view_encoding_notice().is_some());
        let _ = crate::task_driver::update_driven(&mut app, Message::DismissEncodingNotice);
        assert!(app.view_encoding_notice().is_none());
        app.encoding_notice_dismissed = None;
        assert!(!app.model.active_tab().is_read_only());
        let updated = format!("{}extra\n", text_of(&app));
        app.load_active_buffer(&updated);
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        let mut expected = original.to_vec();
        expected.extend_from_slice(b"extra\r\n");
        assert_eq!(std::fs::read(&path).expect("fixture bytes"), expected);

        let _ = crate::task_driver::update_driven(&mut app, Message::OpenEncodingMenu);
        let _ = crate::task_driver::update_driven(&mut app, Message::OpenEncodingMenu);
        assert!(
            app.model.encoding_menu
                == Some(crate::model::EncodingMenu::Warning(
                    app.model.active_tab().load_token
                ))
        );
        assert!(app.view_encoding_notice().is_some());
        let _ = crate::task_driver::update_driven(
            &mut app,
            Message::ReopenWithEncoding(TextEncoding::Windows1252),
        );
        assert!(app.model.encoding_menu.is_none());
        assert!(app.view_encoding_notice().is_none());
        assert_eq!(std::fs::read(&path).expect("fixture bytes"), expected);
    });
}
