use epic_rs::preferences::Preferences;
use tempfile::TempDir;

#[tokio::test]
async fn keeps_choices_and_accepts_files_from_older_versions() {
    let dir = TempDir::new().unwrap();
    assert_eq!(
        Preferences::load(dir.path()).unwrap(),
        Preferences::default()
    );
    std::fs::write(
        dir.path().join("preferences.json"),
        r#"{"parallel": 2, "de_outra_versao": 1}"#,
    )
    .unwrap();
    let saved = Preferences::update(dir.path(), |preferences| {
        preferences.favorites.insert("A".into());
    })
    .await
    .unwrap();
    assert_eq!(saved.parallel, 2);
    assert!(saved.auto_update);
    assert_eq!(Preferences::load(dir.path()).unwrap(), saved);
}

#[test]
fn download_hours_may_cross_midnight() {
    let hours = |from, until| Preferences {
        download_from: from,
        download_until: until,
        ..Preferences::default()
    };
    assert!(hours(0, 0).may_download_at(15));
    let night = hours(23, 7);
    assert!(night.may_download_at(23) && night.may_download_at(6));
    assert!(!night.may_download_at(7) && !night.may_download_at(22));
    let day = hours(8, 12);
    assert!(day.may_download_at(8) && !day.may_download_at(12));
}

#[test]
fn empty_collections_disappear() {
    let mut preferences = Preferences::default();
    preferences.toggle_collection(" Zerar ", "A");
    preferences.toggle_collection("Zerar", "B");
    preferences.toggle_collection("  ", "B");
    assert_eq!(preferences.collections.len(), 1);
    assert_eq!(preferences.collections["Zerar"].len(), 2);
    preferences.toggle_collection("Zerar", "A");
    preferences.toggle_collection("Zerar", "B");
    assert!(preferences.collections.is_empty());
}
