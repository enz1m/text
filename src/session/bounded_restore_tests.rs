use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn sandbox(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "text-app-session-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn security_dir(label: &str) -> PathBuf {
    let dir = sandbox(label);
    std::fs::create_dir_all(&dir).expect("security dir");
    dir
}

fn write_session(
    path: impl AsRef<std::path::Path>,
    bytes: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes.as_ref())
}

#[test]
fn future_version_json_is_read_only_and_preserved() {
    crate::test_fixture::with_locale(|| {
        let path = sandbox("future");
        let original = r#"{"version":99,"tabs":{"tabs":[],"active_path":null},"workspaces":[]}"#;
        write_session(&path, original).unwrap();
        let (snapshot, mut store, origin) = SessionStore::open(path.clone(), None);
        assert_eq!(origin, Origin::ReadOnlyFutureVersion(99));
        assert!(snapshot.tabs().tabs.is_empty());
        assert!(!store.discard_open_tabs());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_file(path);
    });
}

#[test]
fn a_symlink_source_is_not_followed() {
    crate::test_fixture::with_locale(|| {
        use std::os::unix::fs::symlink;
        let dir = security_dir("source-symlink");
        let victim = dir.join("victim.secret");
        write_session(&victim, "PRECIOUS").unwrap();
        let source = dir.join("session.list");
        symlink(&victim, &source).unwrap();
        let (_, _, origin) = SessionStore::open(source, None);
        assert_eq!(origin, Origin::Refused(SessionRefusal::OpenRefused));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "PRECIOUS");
        let _ = std::fs::remove_dir_all(&dir);
    });
}
