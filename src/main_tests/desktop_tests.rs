use super::*;
use enzui_core::activation::ApplicationIntent;

#[test]
fn desktop_uri_intents_preserve_local_names_and_reject_remote_or_malformed_uris() {
    crate::test_fixture::with_locale(|| {
        let paths = desktop::local_paths(&ApplicationIntent::Open(vec![
            "file:///tmp/Text%20Gr%C3%BC%C3%9Fe.txt".into(),
            "https://example.org/private".into(),
            "file://remote/tmp/file.txt".into(),
            "file:///tmp/bad%00name".into(),
        ]));
        assert_eq!(paths, vec![std::path::PathBuf::from("/tmp/Text Grüße.txt")]);
        use std::os::unix::ffi::OsStringExt;
        let name = std::ffi::OsString::from_vec(b"native-\xff.txt".to_vec());
        let request =
            enzui_core::activation::launch_request([name.clone()], std::path::Path::new("/tmp"));
        assert_eq!(
            desktop::local_paths(&request.intent),
            vec![std::path::Path::new("/tmp").join(name)]
        );
    });
}
