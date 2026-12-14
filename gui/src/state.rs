//! Regras da tela que não dependem do desenho.

use std::{
    collections::{HashMap, VecDeque},
    time::Instant,
};

use epic_rs::i18n::{tr, translate};
use epic_rs::{
    download::install::Progress, gog::is_gog, itch::is_itch, library::GameEntry,
    preferences::Preferences, ui::size,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::queue::{Entry, Status};

/// O que o botão grande faz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Install,
    Update,
    Play,
    Pause,
    Resume,
    Queued,
    Cancelling,
    Playing,
}

impl Button {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => translate("Instalar"),
            Self::Update => translate("Atualizar"),
            Self::Play => translate("Jogar"),
            Self::Pause => translate("Pausar"),
            Self::Resume => translate("Continuar"),
            Self::Queued => translate("Na fila"),
            Self::Cancelling => translate("Cancelando…"),
            Self::Playing => translate("Em execução"),
        }
    }

    pub fn enabled(self) -> bool {
        !matches!(self, Self::Queued | Self::Cancelling | Self::Playing)
    }
}

pub fn button_for(
    installed: bool,
    update: bool,
    playing: bool,
    download: Option<&Entry>,
) -> Button {
    if playing {
        return Button::Playing;
    }
    match download.map(|entry| &entry.status) {
        Some(Status::Running) => Button::Pause,
        Some(Status::Waiting) => Button::Queued,
        Some(Status::Cancelling) => Button::Cancelling,
        Some(Status::Paused | Status::Failed(_)) => Button::Resume,
        None if !installed => Button::Install,
        None if update => Button::Update,
        None => Button::Play,
    }
}

/// Que parte da biblioteca a grade mostra.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Group {
    #[default]
    All,
    Favorites,
    Collection(String),
}

impl Group {
    /// Todos os grupos, na ordem do menu.
    pub fn list(preferences: &Preferences) -> Vec<Self> {
        let names = preferences.collections.keys().cloned();
        [Self::All, Self::Favorites]
            .into_iter()
            .chain(names.map(Self::Collection))
            .collect()
    }

    pub fn label(&self) -> &str {
        match self {
            Self::All => translate("Todos os jogos"),
            Self::Favorites => translate("Favoritos"),
            Self::Collection(name) => name,
        }
    }

    pub fn contains(&self, preferences: &Preferences, app: &str) -> bool {
        match self {
            Self::All => true,
            Self::Favorites => preferences.favorites.contains(app),
            Self::Collection(name) => preferences
                .collections
                .get(name)
                .is_some_and(|games| games.contains(app)),
        }
    }
}

/// Loja de onde veio uma conta ou um jogo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Epic,
    Gog,
    Itch,
}

impl Platform {
    pub const ALL: [Self; 3] = [Self::Epic, Self::Gog, Self::Itch];

    pub fn of(id: &str) -> Self {
        if is_gog(id) {
            Self::Gog
        } else if is_itch(id) {
            Self::Itch
        } else {
            Self::Epic
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Epic => "Epic Games",
            Self::Gog => "GOG",
            Self::Itch => "itch.io",
        }
    }
}

/// De que loja e de que conta são os jogos mostrados; vazio é de todas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    pub platform: Option<Platform>,
    pub account: Option<String>,
}

impl Origin {
    pub fn accepts(&self, game: &GameEntry) -> bool {
        self.platform
            .is_none_or(|platform| Platform::of(&game.app_name) == platform)
            && self
                .account
                .as_ref()
                .is_none_or(|account| game.owners.contains(account))
    }

    /// As contas da loja escolhida.
    pub fn accounts<'a>(&self, all: &'a [(String, String)]) -> Vec<&'a (String, String)> {
        all.iter()
            .filter(|(id, _)| self.platform.is_none_or(|it| Platform::of(id) == it))
            .collect()
    }

    /// Esquece a conta que saiu ou que é de outra loja.
    pub fn fit(&mut self, all: &[(String, String)]) {
        let known = self.accounts(all);
        if !known
            .iter()
            .any(|(id, _)| Some(id) == self.account.as_ref())
        {
            self.account = None;
        }
    }
}

/// Horas de jogo, como a pessoa diria.
pub fn played(seconds: u64) -> String {
    match seconds {
        0 => translate("Ainda não jogado").into(),
        1..60 => translate("Menos de um minuto").into(),
        60..3600 => tr!("{} min", seconds / 60),
        3600..36_000 => format!("{},{} h", seconds / 3600, seconds % 3600 / 360),
        _ => format!("{} h", seconds / 3600),
    }
}

/// Minúsculas e sem acentos, para a busca.
pub fn fold(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

/// Todas as palavras digitadas aparecem no título?
pub fn matches(title: &str, query: &str) -> bool {
    let title = fold(title);
    fold(query)
        .split_whitespace()
        .all(|word| title.contains(word))
}

/// Lista nova, mantendo o que se sabia das contas que não responderam: falha de
/// rede não significa que a pessoa deixou de ter o jogo.
pub fn keep_unreachable(
    old: &[GameEntry],
    new: Vec<GameEntry>,
    failed: &[String],
) -> Vec<GameEntry> {
    let mut games: HashMap<String, GameEntry> = new
        .into_iter()
        .map(|game| (game.app_name.clone(), game))
        .collect();
    for game in old {
        let owners = game.owners.iter().filter(|owner| failed.contains(owner));
        for owner in owners {
            games
                .entry(game.app_name.clone())
                .or_insert_with(|| GameEntry {
                    owners: Default::default(),
                    ..game.clone()
                })
                .owners
                .insert(owner.clone());
        }
    }
    let mut games: Vec<GameEntry> = games.into_values().collect();
    games.sort_by_cached_key(|game| fold(&game.title));
    games
}

/// Troca o detalhe técnico das falhas de rede por algo que ajude.
pub fn friendly(error: &str) -> String {
    match error.split_once(": error sending request") {
        Some((what, _)) => tr!("{what}. Confira a conexão com a internet."),
        None => error.to_owned(),
    }
}

/// Velocidade pela média dos últimos segundos, que reage a quedas da internet.
#[derive(Default)]
pub struct Speed {
    samples: VecDeque<(Instant, u64)>,
}

impl Speed {
    const WINDOW: f64 = 5.0;

    pub fn add(&mut self, now: Instant, done: u64) {
        // Recomeçou: outra etapa ou outra rodada.
        if self.samples.back().is_some_and(|(_, last)| *last > done) {
            self.samples.clear();
        }
        self.samples.push_back((now, done));
        while self.samples.len() > 2
            && now.duration_since(self.samples[0].0).as_secs_f64() > Self::WINDOW
        {
            self.samples.pop_front();
        }
    }

    /// Bytes por segundo.
    pub fn rate(&self) -> f64 {
        match (self.samples.front(), self.samples.back()) {
            (Some((start, from)), Some((end, to))) if end > start => {
                (to - from) as f64 / end.duration_since(*start).as_secs_f64()
            }
            _ => 0.0,
        }
    }
}

pub fn describe(progress: Progress, rate: f64) -> String {
    let mut text = tr!("{} de {}", size(progress.done), size(progress.total));
    if rate >= 1000.0 {
        let left = (progress.total.saturating_sub(progress.done) as f64 / rate) as u64;
        text += &tr!("  ·  {}/s  ·  faltam {}", size(rate as u64), duration(left));
    }
    text
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => tr!("{seconds} s"),
        60..3600 => tr!("{} min", seconds.div_ceil(60)),
        _ => tr!("{} h {:02} min", seconds / 3600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::queue::Job;

    #[test]
    fn playtime_reads_naturally() {
        assert_eq!(played(0), "Ainda não jogado");
        assert_eq!(played(59), "Menos de um minuto");
        assert_eq!(played(1375), "22 min");
        assert_eq!(played(9473), "2,6 h");
        assert_eq!(played(114_214), "31 h");
    }

    #[test]
    fn groups_show_only_their_games() {
        let mut preferences = Preferences::default();
        preferences.toggle_favorite("a");
        preferences.toggle_collection("Terror", "b");
        let groups = Group::list(&preferences);
        let labels: Vec<&str> = groups.iter().map(Group::label).collect();
        assert_eq!(labels, ["Todos os jogos", "Favoritos", "Terror"]);
        let shows = |app: &str| {
            groups
                .iter()
                .map(|g| g.contains(&preferences, app))
                .collect()
        };
        assert_eq!(shows("a"), [true, true, false].to_vec());
        let shows: Vec<bool> = shows("b");
        assert_eq!(shows, [true, false, true]);
    }

    #[test]
    fn origin_separates_stores_and_accounts() {
        let game = |app: &str, owners: &[&str]| GameEntry {
            app_name: app.into(),
            owners: owners.iter().map(|owner| (*owner).to_owned()).collect(),
            ..GameEntry::default()
        };
        let games = [
            game("a", &["1", "2"]),
            game("b", &["2"]),
            game("gog-7", &["gog-1"]),
            game("itch-9", &["itch-1"]),
        ];
        let accounts = ["1", "2", "gog-1"].map(|id| (id.to_owned(), id.to_owned()));
        let shown = |origin: &Origin| {
            let games = games.iter().filter(|game| origin.accepts(game));
            games.map(|game| game.app_name.as_str()).collect::<Vec<_>>()
        };
        let mut origin = Origin::default();
        assert_eq!(shown(&origin), ["a", "b", "gog-7", "itch-9"]);
        origin.platform = Some(Platform::Epic);
        assert_eq!(shown(&origin), ["a", "b"]);
        assert_eq!(origin.accounts(&accounts).len(), 2);
        origin.account = Some("1".into());
        origin.fit(&accounts);
        assert_eq!(shown(&origin), ["a"]);
        // A conta não é da loja nova, então deixa de valer.
        origin.platform = Some(Platform::Gog);
        origin.fit(&accounts);
        assert_eq!(shown(&origin), ["gog-7"]);
        origin.account = Some("gog-1".into());
        origin.fit(&accounts[..2]);
        assert_eq!(origin.account, None);
    }

    #[test]
    fn button_follows_the_situation() {
        let entry = |status| Entry {
            app: "a".into(),
            title: "A".into(),
            job: Job::Update,
            status,
            forced: false,
            game: "a".into(),
        };
        assert_eq!(button_for(false, false, false, None), Button::Install);
        assert_eq!(button_for(true, false, false, None), Button::Play);
        assert_eq!(button_for(true, true, false, None), Button::Update);
        assert_eq!(button_for(true, true, true, None), Button::Playing);
        for (status, expected) in [
            (Status::Running, Button::Pause),
            (Status::Waiting, Button::Queued),
            (Status::Paused, Button::Resume),
            (Status::Failed("x".into()), Button::Resume),
        ] {
            assert_eq!(
                button_for(true, true, false, Some(&entry(status))),
                expected
            );
        }
    }

    #[test]
    fn search_ignores_accents_case_and_order() {
        assert!(matches("Pokémon™ Ação", "acao POKEMON"));
        assert!(matches("Qualquer", "  "));
        assert!(!matches("Sonic Mania", "sonic 2"));
    }

    #[test]
    fn unreachable_account_keeps_its_games() {
        let game = |app: &str, owners: &[&str]| GameEntry {
            title: app.into(),
            app_name: app.into(),
            owners: owners.iter().map(|owner| (*owner).to_owned()).collect(),
            ..GameEntry::default()
        };
        let old = [game("a", &["1", "2"]), game("b", &["2"]), game("c", &["1"])];
        // A conta 2 falhou; a 1 respondeu e já não tem `c`.
        let merged = keep_unreachable(&old, vec![game("a", &["1"])], &["2".into()]);
        assert_eq!(merged, [game("a", &["1", "2"]), game("b", &["2"])]);
    }

    #[test]
    fn speed_uses_recent_samples_and_survives_restart() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut speed = Speed::default();
        assert_eq!(speed.rate(), 0.0);
        for second in 0..=10 {
            speed.add(at(second), second * 1_000_000);
        }
        assert_eq!(speed.rate().round(), 1_000_000.0);
        // Conexão parada: a média cai até zerar.
        for second in 11..=17 {
            speed.add(at(second), 10_000_000);
        }
        assert_eq!(speed.rate(), 0.0);
        speed.add(at(18), 5);
        assert_eq!(speed.rate(), 0.0);
    }

    #[test]
    fn network_errors_lose_the_technical_part() {
        let error =
            "não consegui falar com a Epic: error sending request for url (https://x/y): tcp";
        assert_eq!(
            friendly(error),
            "não consegui falar com a Epic. Confira a conexão com a internet."
        );
        assert_eq!(friendly("sem espaço"), "sem espaço");
    }

    #[test]
    fn describes_progress() {
        let progress = Progress {
            done: 1_000_000_000,
            total: 3_000_000_000,
        };
        assert_eq!(
            describe(progress, 10_000_000.0),
            "1,0 GB de 3,0 GB  ·  10,0 MB/s  ·  faltam 4 min"
        );
        assert_eq!(describe(progress, 0.0), "1,0 GB de 3,0 GB");
    }
}
