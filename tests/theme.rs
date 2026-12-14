use std::fs;

use epic_rs::theme::{Color, Theme};
use tempfile::TempDir;

fn import(text: &str) -> anyhow::Result<Theme> {
    let root = TempDir::new().unwrap();
    let path = root.path().join("tema.json");
    fs::write(&path, text).unwrap();
    Theme::import(&path)
}

#[test]
fn every_preset_is_legible_and_survives_a_round_trip() {
    let root = TempDir::new().unwrap();
    for theme in Theme::presets() {
        assert!(theme.is_legible(), "{}", theme.name);
        assert!(
            theme.accent.contrast(theme.accent.ink()) >= 4.5,
            "{}",
            theme.name
        );
        let path = root.path().join("tema.json");
        theme.export(&path).unwrap();
        assert_eq!(Theme::import(&path).unwrap(), theme);
    }
}

#[test]
fn missing_values_are_the_default_and_numbers_are_kept_in_range() {
    let theme =
        import(r##"{"name":" Meu ","accent":"#FF0000","corners":200,"covers":1}"##).unwrap();
    assert_eq!(theme.name, "Meu");
    assert_eq!(theme.accent, Color(255, 0, 0));
    assert_eq!((theme.corners, theme.covers), (20, 70));
    assert_eq!(theme.base, Theme::default().base);
}

#[test]
fn bad_themes_are_refused() {
    for bad in [
        "",
        "[1]",
        r#"{"accent":"vermelho"}"#,
        r##"{"accent":"#12345"}"##,
        // Texto da cor do fundo.
        r##"{"text":"#0e1014"}"##,
    ] {
        assert!(import(bad).is_err(), "{bad}");
    }
    assert!(import(&" ".repeat(70_000)).is_err());
}
