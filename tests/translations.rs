//! Todo texto mostrado à pessoa precisa existir nos outros idiomas.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use epic_rs::api::shop::{Collection, GENRES};

const CALLS: [&str; 5] = ["tr!(", "translate(", "note!(", "warning!(", "@tr("];

fn sources(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.file_name().unwrap() != "i18n.rs" {
            let text = fs::read_to_string(&path).unwrap();
            let end = text.find("#[cfg(test)]").unwrap_or(text.len());
            found.push(text[..end].to_owned());
        }
    }
}

/// O texto entre aspas no começo de `code`, como o programa o vê.
fn literal(code: &str) -> Option<String> {
    let mut chars = code.trim_start().strip_prefix('"')?.chars().peekable();
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(text),
            '\\' => match chars.next()? {
                'n' => text.push('\n'),
                '\n' => while chars.next_if(|char| char.is_whitespace()).is_some() {},
                other => text.push(other),
            },
            char => text.push(char),
        }
    }
}

fn placeholders(text: &str) -> Vec<&str> {
    let mut found: Vec<_> = text
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .collect();
    found.sort_unstable();
    found
}

fn has_words(text: &str) -> bool {
    let outside: String = text
        .split('{')
        .map(|part| part.split_once('}').map_or(part, |(_, rest)| rest))
        .collect();
    outside.chars().any(char::is_alphabetic)
}

fn used() -> BTreeSet<String> {
    let mut files = Vec::new();
    for dir in ["src", "gui/src", "gui/ui"] {
        sources(Path::new(dir), &mut files);
    }
    let mut texts = BTreeSet::new();
    for file in &files {
        for call in CALLS {
            for (at, _) in file.match_indices(call) {
                let mut code = &file[at + call.len()..];
                if call == "note!(" || call == "warning!(" {
                    code = code.split_once(',').map_or("", |(_, rest)| rest);
                }
                texts.extend(literal(code));
            }
        }
    }
    let help = fs::read_to_string("src/cli.rs").unwrap();
    let help = help
        .lines()
        .take_while(|line| !line.contains("A ajuda no idioma"));
    texts.extend(help.filter_map(|line| line.trim().strip_prefix("/// ").map(str::to_owned)));
    texts.extend(GENRES.iter().map(|genre| genre.0.to_owned()));
    texts.extend(Collection::ALL.iter().map(|list| list.name().to_owned()));
    texts.retain(|text| has_words(text));
    texts
}

fn catalog(language: &str) -> BTreeMap<String, String> {
    let path = format!("gui/lang/{language}/LC_MESSAGES/epic-rs-gui.po");
    let file = fs::read_to_string(path).unwrap();
    let entries = file.split("\nmsgid ").skip(1).map(|entry| {
        let (id, text) = entry.split_once("\nmsgstr ").unwrap();
        (literal(id).unwrap(), literal(text).unwrap())
    });
    entries.collect()
}

#[test]
fn every_text_is_translated() {
    let used = used();
    assert!(used.len() > 500, "só achei {} textos", used.len());
    for language in ["en", "es"] {
        let catalog = catalog(language);
        let missing: Vec<_> = used
            .iter()
            .filter(|text| catalog.get(*text).is_none_or(String::is_empty))
            .collect();
        assert!(
            missing.is_empty(),
            "sem tradução em {language}: {missing:#?}"
        );
        let extra: Vec<_> = catalog.keys().filter(|id| !used.contains(*id)).collect();
        assert!(extra.is_empty(), "sobrando em {language}: {extra:#?}");
        for (id, text) in &catalog {
            assert_eq!(placeholders(id), placeholders(text), "{language}: {id}");
        }
    }
}
