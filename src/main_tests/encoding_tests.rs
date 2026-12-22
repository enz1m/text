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
fn latin1_opens_as_editable_text_and_saves_back_in_latin1() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("latin1.txt", LATIN1);
        let mut app = open(&path);
        let tab = app.model.active_tab();
        assert!(
            tab.buffer.large().is_none() && !tab.is_read_only(),
            "not a byte preview"
        );
        assert_eq!(tab.encoding, TextEncoding::Windows1252, "detected");
        assert_eq!(text_of(&app), "café naïve über\n", "decoded");

        app.load_active_buffer("café naïve über\nÀ bientôt\n");
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert_eq!(
            std::fs::read(&path).expect("saved"),
            b"caf\xe9 na\xefve \xfcber\n\xc0 bient\xf4t\n",
            "saved in the original encoding"
        );
        assert!(!app.model.active_tab().dirty, "clean after the save");
    });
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
fn utf16_with_bom_round_trips_and_binary_stays_a_byte_preview() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("naïve\n".encode_utf16().flat_map(u16::to_le_bytes));
        let path = dir.write("utf16.txt", &utf16);
        let mut app = open(&path);
        assert_eq!(text_of(&app), "naïve\n", "decoded from UTF-16 LE");
        app.load_active_buffer("naïve!\n");
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        let mut expected = vec![0xFF, 0xFE];
        expected.extend("naïve!\n".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            std::fs::read(&path).expect("saved"),
            expected,
            "byte order mark and UTF-16 LE kept"
        );

        let binary = dir.write("image.bin", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x01");
        let app = open(&binary);
        assert!(
            app.model
                .active_tab()
                .buffer
                .large()
                .is_some_and(large_doc::LargeDocument::is_binary_preview),
            "binary data is not decoded as text"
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

#[test]
fn utf8_with_form_feeds_stays_utf8() {
    crate::test_fixture::with_locale(|| {
        let dir = TempDir::new();
        let path = dir.write("pages.txt", "café\n\u{c}über\n".as_bytes());
        let mut app = open(&path);
        assert_eq!(text_of(&app), "café\n\u{c}über\n");
        app.load_active_buffer("café\n\u{c}über é\n");
        app.picker.failure = Some("an earlier failure".to_owned());
        let _ = crate::task_driver::update_driven(&mut app, Message::SaveFile);
        assert_eq!(
            std::fs::read(&path).expect("saved"),
            "café\n\u{c}über é\n".as_bytes()
        );
        assert_eq!(app.picker.failure, None);
    });
}
