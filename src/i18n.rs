//! Idiomas. Os textos são escritos em português no código, e as traduções ficam em
//! `gui/lang`, num arquivo por idioma que serve também para as telas.

use std::{
    collections::HashMap,
    sync::{
        LazyLock,
        atomic::{AtomicU8, Ordering},
    },
};

pub use epic_rs_macros::tr;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Pt,
    En,
    Es,
}

type Catalog = HashMap<String, String>;

static CURRENT: AtomicU8 = AtomicU8::new(0);
static ENGLISH: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../gui/lang/en/LC_MESSAGES/epic-rs-gui.po")));
static SPANISH: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../gui/lang/es/LC_MESSAGES/epic-rs-gui.po")));

impl Language {
    pub const ALL: [Self; 3] = [Self::Pt, Self::En, Self::Es];

    pub fn name(self) -> &'static str {
        match self {
            Self::Pt => "Português",
            Self::En => "English",
            Self::Es => "Español",
        }
    }

    /// Código das traduções das telas.
    pub fn code(self) -> &'static str {
        match self {
            Self::Pt => "pt",
            Self::En => "en",
            Self::Es => "es",
        }
    }

    /// Código que a Epic usa.
    pub fn epic(self) -> &'static str {
        match self {
            Self::Pt => "pt-BR",
            Self::En => "en-US",
            Self::Es => "es-MX",
        }
    }

    /// Começo do nome do idioma nas listas da Epic, como em `Spanish (Spain)`.
    pub fn epic_name(self) -> &'static str {
        match self {
            Self::Pt => "Portuguese (Brazil",
            Self::En => "English",
            Self::Es => "Spanish",
        }
    }

    /// O do sistema; inglês, se não for nenhum dos que temos.
    pub fn system() -> Self {
        sys_locale::get_locale().map_or(Self::En, |locale| Self::from_locale(&locale))
    }

    fn from_locale(locale: &str) -> Self {
        let locale = locale.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|language| locale.starts_with(language.code()))
            .unwrap_or(Self::En)
    }

    fn catalog(self) -> Option<&'static Catalog> {
        match self {
            Self::Pt => None,
            Self::En => Some(&ENGLISH),
            Self::Es => Some(&SPANISH),
        }
    }
}

pub fn current() -> Language {
    Language::ALL[usize::from(CURRENT.load(Ordering::Relaxed)) % Language::ALL.len()]
}

pub fn set(language: Language) {
    CURRENT.store(language as u8, Ordering::Relaxed);
}

/// Formatos de data do idioma atual, para o `chrono`.
pub fn date() -> &'static str {
    match current() {
        Language::En => "%b %-d, %Y",
        Language::Pt | Language::Es => "%d/%m/%Y",
    }
}

pub fn date_time() -> &'static str {
    match current() {
        Language::En => "%b %-d, %Y %H:%M",
        Language::Pt | Language::Es => "%d/%m/%Y %H:%M",
    }
}

/// Sem o ano, para o que acontece logo.
pub fn soon() -> &'static str {
    match current() {
        Language::Pt => "%d/%m às %H:%M",
        Language::En => "%b %-d, %H:%M",
        Language::Es => "%d/%m a las %H:%M",
    }
}

/// Troca o ponto decimal pelo do idioma atual.
pub fn decimal(number: &str) -> String {
    match current() {
        Language::En => number.to_owned(),
        Language::Pt | Language::Es => number.replace('.', ","),
    }
}

/// Um texto fixo no idioma atual; sem tradução, continua em português.
pub fn translate(text: &'static str) -> &'static str {
    lookup(current(), text)
}

/// O mesmo para um texto que não é fixo no programa.
pub fn translate_any(text: &str) -> String {
    let catalog = current().catalog();
    catalog
        .and_then(|catalog| catalog.get(text))
        .map_or(text, String::as_str)
        .to_owned()
}

fn lookup(language: Language, text: &'static str) -> &'static str {
    let catalog = language.catalog();
    catalog
        .and_then(|catalog| catalog.get(text))
        .map_or(text, String::as_str)
}

/// Usada por [`tr!`]: troca cada `{...}` da tradução pelo valor de mesmo nome. Os sem
/// nome seguem a ordem do original, e `{1}` é o segundo dele.
#[doc(hidden)]
pub fn fill(text: &'static str, values: &[(&str, String)]) -> String {
    fill_in(translate(text), values)
}

fn fill_in(text: &str, values: &[(&str, String)]) -> String {
    let mut used = vec![false; values.len()];
    let mut output = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        output.push_str(&rest[..at]);
        let brace = &rest[at..=at];
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            output.push_str(brace);
            rest = after;
            continue;
        }
        let Some(end) = rest.find('}').filter(|_| brace == "{") else {
            continue;
        };
        let key = &rest[..end];
        rest = &rest[end + 1..];
        let next = values
            .iter()
            .zip(&used)
            .position(|((name, _), used)| *name == key && !used)
            .or_else(|| values.iter().position(|(name, _)| *name == key))
            .or_else(|| key.parse().ok().filter(|index| *index < values.len()));
        if let Some(index) = next {
            used[index] = true;
            output.push_str(&values[index].1);
        }
    }
    output + rest
}

/// Lê um arquivo `.po`: pares de `msgid` e `msgstr`, que podem ocupar várias linhas.
fn parse(file: &str) -> Catalog {
    let mut catalog = Catalog::new();
    let (mut id, mut text, mut in_text) = (String::new(), String::new(), false);
    for line in file.lines().chain(["msgid \"\""]) {
        let line = line.trim();
        let quoted = if let Some(rest) = line.strip_prefix("msgid ") {
            let (id, text) = (std::mem::take(&mut id), std::mem::take(&mut text));
            if !id.is_empty() && !text.is_empty() {
                catalog.insert(id, text);
            }
            in_text = false;
            rest
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            in_text = true;
            rest
        } else if line.starts_with('"') {
            line
        } else {
            continue;
        };
        let target = if in_text { &mut text } else { &mut id };
        let mut chars = quoted.trim_matches('"').chars();
        // `trim_matches` levaria junto uma aspa do texto no fim da linha.
        if quoted.ends_with("\\\"\"") {
            chars = quoted[1..quoted.len() - 1].chars();
        }
        while let Some(char) = chars.next() {
            target.push(match char {
                '\\' => match chars.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => break,
                },
                char => char,
            });
        }
    }
    catalog
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_to_the_place_the_translation_asks() {
        let values = [
            ("", "1".to_owned()),
            ("", "2".into()),
            ("nome:#", "x".into()),
        ];
        assert_eq!(fill_in("{} {} {nome:#} {{}}", &values), "1 2 x {}");
        assert_eq!(fill_in("{nome:#}: {1}, {0}", &values), "x: 2, 1");
        assert_eq!(fill_in("nada } {falta}", &values), "nada  ");
    }

    #[test]
    fn reads_the_catalog_format() {
        let file = "# nota\nmsgid \"\"\nmsgstr \"cabeçalho\"\n\nmsgid \"a \"\n\"b\"\nmsgstr \"diz \\\"oi\\\"\"\n\nmsgid \"falta\"\nmsgstr \"\"\n";
        let catalog = parse(file);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog["a b"], "diz \"oi\"");
    }

    #[test]
    fn picks_the_language_of_the_system() {
        assert_eq!(Language::from_locale("pt_BR.UTF-8"), Language::Pt);
        assert_eq!(Language::from_locale("es-AR"), Language::Es);
        assert_eq!(Language::from_locale("fr-FR"), Language::En);
    }
}
