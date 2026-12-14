//! Liga as telas às ações.
//!
//! O estado vive atrás de um `Mutex` e qualquer tarefa pode alterá-lo. Depois ela
//! chama `render`, que agenda uma pintura na thread da janela.

mod appearance;
mod couch;
mod friends;
mod menu;
mod shop;

use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Local, Timelike, Utc};
use epic_rs::i18n::{self, Language, tr, translate};
use epic_rs::{
    accounts::{Accounts, Removal, parse_code},
    actions::{
        self, account_name,
        cloud::{self, Action, Situation},
        detect::Places,
        games, play,
    },
    api::{
        achievements::{self, Achievement},
        http_client, playtime,
        store::{self, FreeGame},
        update,
    },
    config,
    download::{
        install::{Progress, folder_name},
        limit::SPEED,
    },
    gog::{account::code_from, is_gog},
    installed::{Choice, Registry},
    itch::{self, is_itch},
    launch::proton::{self, Proton},
    library::{self, GameEntry, is_epic},
    preferences::{Preferences, Sort},
    saves::State as SaveState,
    ui::{Question, Ui, size},
};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};
use tokio::{io::AsyncWriteExt, runtime::Handle, sync::oneshot, task::AbortHandle};

use crate::{
    covers::{Covers, Pixels},
    desktop,
    queue::{Entry, Job, Queue, Status},
    state::{
        Button, Group, Origin, Platform, Speed, button_for, describe, friendly, keep_unreachable,
        matches, played,
    },
    ui::{
        AccountItem, AchievementItem, AddonItem, App as Window, Detail, DownloadItem, GameItem,
        Hero, StoreItem,
    },
};

/// Tamanho das imagens (capa, banner) para telas comuns e para as grandes.
const SMALL: Art = Art {
    cover: (240, 320),
    banner: (1280, 720),
};
const LARGE: Art = Art {
    cover: (360, 480),
    banner: (2560, 1440),
};
/// Largura da janela, em pontos da tela, a partir da qual vale a arte grande.
const LARGE_WINDOW: u32 = 1800;
/// Opções de limite, em MB/s; zero é sem limite.
const SPEEDS: [u64; 7] = [0, 1, 2, 5, 10, 20, 50];
/// De quanto em quanto tempo procurar jogos e versões novas.
const CHECK_INTERVAL: Duration = Duration::from_hours(1);
/// Na ordem do menu.
const SORTS: [Sort; 3] = [Sort::Title, Sort::LastPlayed, Sort::MostPlayed];
/// Põe os textos das telas no idioma atual.
pub fn translate_window() {
    // O português é o idioma original e não tem arquivo.
    let code = match i18n::current() {
        Language::Pt => "",
        language => language.code(),
    };
    let _ = slint::select_bundled_translation(code);
}

/// Espaço em disco para as imagens guardadas.
const IMAGES_LIMIT: u64 = 400 << 20;
/// Conquistas mostradas antes de pedir mais.
const ACHIEVEMENTS: usize = 6;
const BADGE: u32 = 96;
const TIME_FILE: &str = "playtime.json";
const STORE_IMAGE: (u32, u32) = (560, 315);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Art {
    cover: (u32, u32),
    banner: (u32, u32),
}

impl Default for Art {
    fn default() -> Self {
        SMALL
    }
}

type EpicTime = HashMap<String, HashMap<String, u64>>;

#[derive(Default)]
struct State {
    games: Vec<GameEntry>,
    registry: Registry,
    protons: Vec<Proton>,
    /// Contas conectadas: id e nome.
    accounts: Vec<(String, String)>,
    default_account: Option<String>,
    loading: bool,
    adding: bool,

    selected: Option<String>,
    query: String,
    installed_only: bool,
    group: Group,
    origin: Origin,
    /// Conta → jogo → segundos, segundo a Epic.
    epic_time: EpicTime,

    updates: HashSet<String>,
    queue: Queue,
    running: HashMap<String, AbortHandle>,
    /// Interrompidos pelo programa, que voltam sozinhos quando puderem.
    held: HashSet<String>,
    /// Atualizações que a pessoa cancelou; não voltam sozinhas nesta execução.
    declined: HashSet<String>,
    preferences: Preferences,
    progress: HashMap<String, (Progress, Speed)>,
    playing: HashSet<String>,
    /// Último aviso de cada jogo, mostrado ao lado do botão.
    status: HashMap<String, String>,
    /// Download e espaço em disco, dos que já consultamos.
    sizes: HashMap<String, games::Summary>,
    cloud: HashMap<String, String>,

    covers: HashMap<String, Pixels>,
    /// Tamanho pedido da capa que está guardada.
    cover_sizes: HashMap<String, (u32, u32)>,
    /// Só os do jogo aberto e do destaque.
    banners: HashMap<String, Pixels>,
    /// Os banners guardados são de outro tamanho.
    stale_banners: bool,
    art: Art,
    detecting: bool,

    /// Conquistas do jogo aberto na tela e a conta consultada.
    achievements: Option<(String, String, Vec<Achievement>)>,
    /// Quantas mostrar.
    achievements_shown: usize,
    achievement_icons: HashMap<String, Pixels>,

    shop: shop::Shop,
    free: Vec<FreeGame>,
    /// Por que a lista de jogos grátis está vazia.
    store_error: Option<String>,
    store_images: HashMap<String, Pixels>,
    /// Conta que a loja vai usar; sem escolha, a padrão.
    store_account: Option<String>,
    store_open: bool,
    questions: VecDeque<(Question, oneshot::Sender<usize>)>,
    toast: Option<(u64, String, bool)>,
    toast_count: u64,
    couch: couch::Couch,
    friends: friends::Friends,
    /// A página dos amigos está na tela.
    friends_shown: bool,
    /// Imagem de fundo, já no tamanho de mostrar.
    backdrop: Option<Pixels>,
    /// Versão do epic-rs que saiu depois desta.
    new_version: Option<String>,
    /// Fechada, mas com o programa ainda funcionando.
    hidden: bool,
    tray: bool,
    autostart: bool,
    /// Sair quando o jogo aberto terminar.
    leaving: bool,
}

impl State {
    /// Responde a pergunta na tela e passa para a próxima.
    fn answer(&mut self, choice: usize) {
        if let Some((_, sender)) = self.questions.pop_front() {
            let _ = sender.send(choice);
        }
        let next = self.questions.front();
        self.couch.choice = next.map_or(0, |(question, _)| question.suggested);
    }

    fn game(&self, app: &str) -> Option<&GameEntry> {
        self.games.iter().find(|game| game.app_name == app)
    }

    fn is_installed(&self, app: &str) -> bool {
        self.registry
            .games
            .get(app)
            .is_some_and(|game| game.complete)
    }

    fn store_account(&self) -> Option<usize> {
        let wanted = self
            .store_account
            .as_ref()
            .filter(|id| self.accounts.iter().any(|(known, _)| known == *id))
            .or(self.default_account.as_ref());
        // As das outras lojas vêm depois das da Epic na lista.
        let epic = || self.accounts.iter().take_while(|(id, _)| is_epic(id));
        let found = epic().position(|(id, _)| Some(id) == wanted);
        found.or(epic().next().map(|_| 0))
    }

    fn is_official(&self, app: &str) -> bool {
        self.registry
            .games
            .get(app)
            .is_some_and(|game| game.official)
    }

    /// Jogo em destaque: o último jogado ou, sem histórico, um instalado.
    fn hero(&self) -> Option<&GameEntry> {
        if !self.query.trim().is_empty() || self.group != Group::All {
            return None;
        }
        self.games
            .iter()
            .filter(|game| !game.hidden && self.is_installed(&game.app_name))
            .filter(|game| self.origin.accepts(game))
            .max_by_key(|game| self.registry.last_played.get(&game.app_name))
    }

    fn button(&self, app: &str) -> Button {
        button_for(
            self.is_installed(app),
            self.updates.contains(app),
            self.playing.contains(app),
            self.queue.get(app),
        )
    }

    /// Contas que têm o jogo, na ordem mostrada.
    fn owners(&self, app: &str) -> Vec<&(String, String)> {
        let owners = self.game(app).map(|game| &game.owners);
        self.accounts
            .iter()
            .filter(|(id, _)| owners.is_some_and(|owners| owners.contains(id)))
            .collect()
    }

    /// Conta e Proton que o jogo vai usar, como índices do que a tela mostra.
    fn choice(&self, app: &str) -> (usize, usize) {
        let saved = self.registry.choices.get(app);
        let owners = self.owners(app);
        let find = |id: Option<&String>| owners.iter().position(|(known, _)| Some(known) == id);
        let owner = find(saved.map(|choice| &choice.account))
            .or_else(|| find(self.default_account.as_ref()))
            .unwrap_or(0);
        let find = |path: Option<&PathBuf>| {
            self.protons
                .iter()
                .position(|proton| Some(&proton.path) == path)
        };
        let proton = find(saved.map(|choice| &choice.proton))
            .or_else(|| find(self.registry.last_proton.as_ref()))
            .unwrap_or(0);
        (owner, proton)
    }

    /// O que impede os downloads de começar agora, se algo impede.
    fn waiting_for(&self) -> Option<String> {
        let preferences = &self.preferences;
        if preferences.pause_while_playing && !self.playing.is_empty() {
            return Some(translate("Continua quando você fechar o jogo").into());
        }
        (!preferences.may_download_at(Local::now().hour()))
            .then(|| tr!("Começa às {}h", preferences.download_from))
    }

    /// Complementos que as contas têm para um jogo.
    fn addons(&self, app: &str) -> impl Iterator<Item = &GameEntry> {
        let item = self.game(app).map(|game| game.catalog_item_id.as_str());
        self.games
            .iter()
            .filter(move |game| item.is_some() && game.addon_of.as_deref() == item)
    }

    /// Código do jogo de um complemento; de um jogo, o dele mesmo.
    fn base(&self, app: &str) -> String {
        let item = self.game(app).and_then(|game| game.addon_of.as_ref());
        item.and_then(|item| self.games.iter().find(|game| game.catalog_item_id == *item))
            .map_or_else(|| app.to_owned(), |game| game.app_name.clone())
    }

    /// Segundos jogados, com qualquer conta e por qualquer launcher.
    fn time(&self, app: &str) -> u64 {
        let epic = self.epic_time.values().filter_map(|games| games.get(app));
        epic.sum::<u64>() + self.registry.played.get(app).copied().unwrap_or(0)
    }

    fn visible(&self) -> Vec<&GameEntry> {
        let mut games: Vec<&GameEntry> = self
            .games
            .iter()
            .filter(|game| {
                !game.hidden
                    && (!self.installed_only || self.is_installed(&game.app_name))
                    && self.group.contains(&self.preferences, &game.app_name)
                    && self.origin.accepts(game)
                    && matches(&game.title, &self.query)
            })
            .collect();
        match self.preferences.sort {
            // A lista já vem em ordem alfabética, com os instalados na frente.
            Sort::Title => games.sort_by_key(|game| !self.is_installed(&game.app_name)),
            Sort::LastPlayed => {
                games.sort_by_key(|g| Reverse(self.registry.last_played.get(&g.app_name)));
            }
            Sort::MostPlayed => games.sort_by_key(|game| Reverse(self.time(&game.app_name))),
        }
        games
    }
}

pub struct App {
    accounts: Accounts,
    covers: Covers,
    cache_dir: PathBuf,
    state_dir: PathBuf,
    config_dir: PathBuf,
    state: Mutex<State>,
    window: Weak<Window>,
    runtime: Handle,
    painting: AtomicBool,
}

impl App {
    pub fn new(
        accounts: Accounts,
        covers: Covers,
        window: &Window,
        runtime: Handle,
    ) -> Result<Arc<Self>> {
        let cache_dir = config::cache_dir()?;
        let state_dir = config::state_dir()?;
        let config_dir = config::config_dir()?;
        let preferences = Preferences::load(&config_dir)?;
        SPEED.set(preferences.speed_limit);
        let state = State {
            preferences,
            games: library::load_cached(&cache_dir),
            epic_time: load_time(&cache_dir),
            registry: Registry::load(&state_dir)?,
            protons: proton::find(&config::home()?),
            ..State::default()
        };
        Ok(Arc::new(Self {
            accounts,
            covers,
            cache_dir,
            state_dir,
            config_dir,
            state: Mutex::new(state),
            window: window.as_weak(),
            runtime,
            painting: AtomicBool::new(false),
        }))
    }

    /// Um pânico em outra tarefa não pode derrubar a janela inteira.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start(self: &Arc<Self>, background: bool) {
        self.state().hidden = background;
        self.state().autostart = desktop::starts_with_session();
        self.show_tray();
        self.connect();
        let covers = self.covers.clone();
        self.runtime
            .spawn_blocking(move || covers.clean(IMAGES_LIMIT));
        if let Err(error) = self.load_accounts() {
            self.toast(&format!("{error:#}"), true);
        }
        {
            // O que ficou pela metade continua sozinho.
            let mut state = self.state();
            let unfinished: Vec<(String, String)> = state
                .registry
                .games
                .iter()
                .filter(|(_, game)| !game.complete && game.path.is_dir())
                .map(|(app, game)| (app.clone(), game.title.clone()))
                .collect();
            for (app, title) in unfinished {
                let base = state.base(&app);
                state.queue.add(&app, &title, Job::Install);
                state.queue.belongs(&app, &base);
            }
        }
        self.load_covers();
        self.load_banners();
        self.refresh();
        self.pump();
        self.render();
        self.watch_clock();
    }

    /// O horário de baixar começa e acaba, e jogos ganham versões novas, sem
    /// ninguém clicar em nada.
    fn watch_clock(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let mut checked = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                app.apply_rules();
                let playing = !app.state().playing.is_empty();
                if checked.elapsed() > CHECK_INTERVAL && !playing {
                    checked = Instant::now();
                    app.refresh();
                }
            }
        });
    }

    fn set_preferences(self: &Arc<Self>, change: impl FnOnce(&mut Preferences) + Send + 'static) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            match Preferences::update(&app.config_dir, change).await {
                Ok(preferences) => {
                    SPEED.set(preferences.speed_limit);
                    let mut state = app.state();
                    // A coleção aberta pode ter ficado vazia.
                    if !Group::list(&preferences).contains(&state.group) {
                        state.group = Group::All;
                    }
                    state.preferences = preferences;
                    drop(state);
                    app.apply_rules();
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    /// `None` segue o idioma do sistema.
    fn set_language(self: &Arc<Self>, language: Option<Language>) {
        self.set_preferences(move |preferences| preferences.language = language);
        i18n::set(language.unwrap_or_else(Language::system));
        translate_window();
        desktop::refresh_tray();
        self.forget_shop();
        // Os nomes e as situações na tela também têm idioma.
        let open = {
            let mut state = self.state();
            state.status.clear();
            state.achievements = None;
            state.selected.clone()
        };
        if let Some(id) = open {
            self.load_achievements(&id);
        }
        self.refresh();
        self.render();
    }

    /// Marca e desmarca as coleções de um jogo até a pessoa concluir.
    fn choose_collections(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            loop {
                let (title, names, mut options) = {
                    let state = app.state();
                    let collections = &state.preferences.collections;
                    let names: Vec<String> = collections.keys().cloned().collect();
                    let options = collections.iter().map(|(name, games)| {
                        let mark = if games.contains(&id) { "✓  " } else { "" };
                        format!("{mark}{name}")
                    });
                    let title = state.game(&id).map(|game| game.title.clone());
                    (
                        title.unwrap_or_default(),
                        names,
                        options.collect::<Vec<_>>(),
                    )
                };
                options.push(translate("Concluir").into());
                let answer = app.ask(Question {
                    title: tr!("Coleções de {title}"),
                    suggested: options.len() - 1,
                    options,
                    can_assume: false,
                });
                let Ok(Some(name)) = answer.await.map(|index| names.get(index).cloned()) else {
                    return;
                };
                let change = {
                    let id = id.clone();
                    move |preferences: &mut Preferences| preferences.toggle_collection(&name, &id)
                };
                match Preferences::update(&app.config_dir, change).await {
                    Ok(preferences) => app.state().preferences = preferences,
                    Err(error) => return app.toast(&format!("{error:#}"), true),
                }
                app.render();
            }
        });
    }

    async fn load_time(self: &Arc<Self>) -> Result<()> {
        let http = http_client()?;
        for id in self.accounts.ids()? {
            let token = self.accounts.access_token(&id).await?.access_token;
            let times = playtime::fetch(&http, &token, playtime::BASE_URL, &id).await?;
            self.state().epic_time.insert(id, times);
        }
        let times = self.state().epic_time.clone();
        fs::write(self.cache_dir.join(TIME_FILE), serde_json::to_vec(&times)?)?;
        self.render();
        Ok(())
    }

    fn connect(self: &Arc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if let Ok(url) = self.accounts.login_url() {
            window.set_login_url(url.as_str().into());
        }
        self.connect_shop(&window);
        self.connect_appearance(&window);
        self.connect_couch(&window);
        self.connect_friends(&window);
        macro_rules! on {
            ($event:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = Arc::clone(self);
                window.$event(move |$($arg),*| { $body; });
            }};
        }
        on!(on_open, |app, id| app.open(&id));
        on!(on_main_action, |app, id| app.main_action(&id));
        on!(on_play_anyway, |app, id| app.play(&id));
        on!(on_more_achievements, |app| {
            app.state().achievements_shown += 30;
            app.render();
            let next = Arc::clone(&app);
            app.runtime
                .spawn(async move { next.load_achievement_icons().await });
        });
        on!(on_repair, |app, id| app.repair(&id));
        on!(on_choose_parts, |app, id| app.enqueue(&id, Job::Parts));
        on!(on_install_components, |app, id| app.install_components(&id));
        on!(on_uninstall, |app, id| app.uninstall(&id));
        on!(on_check_saves, |app, id| app.check_saves(&id));
        on!(on_open_folder, |app, id| app.open_folder(&id));
        on!(on_choose_folder, |app| app.choose_folder());
        on!(
            on_get_new_version,
            |app| if let Err(error) = epic_rs::sys::open(update::PAGE.as_ref()) {
                app.toast(&error.to_string(), true);
            }
        );
        on!(on_pick_owner, |app, id, index| app.pick(
            &id,
            Some(index),
            None
        ));
        on!(on_pick_proton, |app, id, index| app.pick(
            &id,
            None,
            Some(index)
        ));
        on!(on_toggle_download, |app, id| app.toggle_download(&id));
        on!(on_toggle_favorite, |app, id| app.set_preferences(
            move |preferences| preferences.toggle_favorite(&id)
        ));
        on!(on_toggle_collection, |app, id, name| app.set_preferences(
            move |preferences| preferences.toggle_collection(&name, &id)
        ));
        on!(on_choose_collections, |app, id| app.choose_collections(&id));
        on!(on_pick_group, |app, index| {
            {
                let mut state = app.state();
                let groups = Group::list(&state.preferences);
                let index = usize::try_from(index).unwrap_or(0);
                state.group = groups.into_iter().nth(index).unwrap_or_default();
            }
            app.render();
        });
        on!(on_pick_platform, |app, index| {
            {
                let state = &mut *app.state();
                let index = usize::try_from(index - 1).ok();
                state.origin.platform = index.and_then(|i| Platform::ALL.get(i)).copied();
                state.origin.fit(&state.accounts);
            }
            app.render();
        });
        on!(on_pick_account, |app, index| {
            {
                let state = &mut *app.state();
                let accounts = state.origin.accounts(&state.accounts);
                let index = usize::try_from(index - 1).ok();
                let account = index.and_then(|i| accounts.get(i));
                state.origin.account = account.map(|(id, _)| id.clone());
            }
            app.render();
        });
        on!(on_pick_sort, |app, index| {
            let sort = usize::try_from(index).ok().and_then(|i| SORTS.get(i));
            let sort = sort.copied().unwrap_or_default();
            app.set_preferences(move |preferences| preferences.sort = sort);
        });
        on!(on_cancel_download, |app, id| app.cancel_download(&id));
        on!(on_download_now, |app, id| {
            app.state().queue.force(&id);
            app.pump();
            app.render();
        });
        on!(on_set_language, |app, index| {
            let index = usize::try_from(index - 1).ok();
            let language = index.and_then(|i| Language::ALL.get(i)).copied();
            app.set_language(language);
        });
        on!(on_set_auto_update, |app, on| app.set_preferences(
            move |preferences| preferences.auto_update = on
        ));
        on!(on_set_pause_while_playing, |app, on| app.set_preferences(
            move |preferences| preferences.pause_while_playing = on
        ));
        on!(on_set_close_to_tray, |app, on| app.set_preferences(
            move |preferences| preferences.close_to_tray = on
        ));
        on!(on_set_notifications, |app, on| app.set_preferences(
            move |preferences| preferences.notifications = on
        ));
        on!(on_set_autostart, |app, on| {
            if let Err(error) = desktop::set_start_with_session(on) {
                app.toast(&tr!("Não consegui mudar o início: {error:#}"), true);
            }
            app.state().autostart = desktop::starts_with_session();
            app.render();
        });
        on!(on_set_speed, |app, index| {
            let limit = SPEEDS.get(usize::try_from(index).unwrap_or(0));
            let limit = limit.copied().unwrap_or(0) * 1_000_000;
            app.set_preferences(move |preferences| preferences.speed_limit = limit);
        });
        on!(on_set_parallel, |app, index| {
            let count = u8::try_from(index + 1).unwrap_or(1);
            app.set_preferences(move |preferences| preferences.parallel = count);
        });
        on!(on_set_hours, |app, from, until| {
            let hour = |index: i32| u8::try_from(index).unwrap_or(0).min(23);
            app.set_preferences(move |preferences| {
                preferences.download_from = hour(from);
                preferences.download_until = hour(until);
            });
        });
        on!(on_search, |app, text, installed| {
            {
                let mut state = app.state();
                state.query = text.to_string();
                state.installed_only = installed;
            }
            app.render();
        });
        on!(on_detect, |app| app.detect());
        on!(on_login, |app| app.login());
        on!(on_login_gog, |app| app.login_gog());
        on!(on_open_itch_keys, |app| app.open_itch_keys());
        on!(on_login_itch, |app, key| app.login_itch(&key));
        on!(on_sign_out, |app, id| app.sign_out(&id));
        on!(on_refresh, |app| app.refresh());
        on!(on_answer, |app, index| {
            app.state().answer(usize::try_from(index).unwrap_or(0));
            app.render();
        });
        on!(on_dismiss, |app| {
            app.state().toast = None;
            app.render();
        });
        on!(on_copied, |app| app.toast(
            translate("Endereço copiado. Abra numa janela anônima do navegador."),
            false
        ));
        on!(on_submit_code, |app, code| app.add_account(&code));
        on!(on_make_default, |app, id| app.make_default(&id));

        let app = Arc::clone(self);
        window.window().on_close_requested(move || {
            let stays = {
                let mut state = app.state();
                state.hidden = true;
                state.tray && state.preferences.close_to_tray
            };
            if !stays {
                app.quit();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    fn quit(&self) {
        let mut state = self.state();
        if state.playing.is_empty() {
            // Um download interrompido continua na próxima vez.
            let _ = slint::quit_event_loop();
            return;
        }
        // Os saves ainda precisam ser enviados quando o jogo fechar.
        state.leaving = true;
        state.hidden = true;
        let _ = self.window.upgrade_in_event_loop(|window| {
            let _ = window.hide();
        });
    }

    fn show_tray(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            // Ao entrar na sessão, a bandeja pode demorar a aparecer.
            for _ in 0..10 {
                let (open, quit) = (Arc::clone(&app), Arc::clone(&app));
                let tray = desktop::tray(
                    Box::new(move || open.bring_back()),
                    Box::new(move || quit.quit()),
                );
                if tray.await.is_ok() {
                    app.state().tray = true;
                    return app.render();
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            // Sem ícone não haveria como chegar à janela.
            if app.state().hidden {
                app.bring_back();
            }
        });
    }

    fn notify(self: &Arc<Self>, title: &str, text: &str, image: Option<PathBuf>) {
        if !self.state().preferences.notifications {
            return;
        }
        let (title, text) = (title.to_owned(), friendly(text));
        self.runtime.spawn(async move {
            // Nem todo ambiente mostra notificações; o aviso também está na janela.
            let _ = desktop::notify(&title, &text, image.as_deref()).await;
        });
    }

    fn load_accounts(&self) -> Result<()> {
        let accounts: Vec<(String, String)> = self
            .accounts
            .ids()?
            .into_iter()
            .chain(self.accounts.gog().ids()?)
            .chain(self.accounts.itch().ids()?)
            .map(|id| {
                let name = account_name(&self.accounts, &id);
                (id, name)
            })
            .collect();
        let default = self.accounts.default_id()?;
        let mut state = self.state();
        state.origin.fit(&accounts);
        state.accounts = accounts;
        state.default_account = default;
        Ok(())
    }

    fn load_registry(self: &Arc<Self>) {
        match Registry::load(&self.state_dir) {
            Ok(registry) => self.state().registry = registry,
            Err(error) => self.toast(&format!("{error:#}"), true),
        }
    }

    fn task(self: &Arc<Self>, id: &str) -> TaskUi {
        TaskUi {
            app: Arc::clone(self),
            id: id.to_owned(),
            warning: Mutex::default(),
        }
    }

    fn toast(self: &Arc<Self>, text: &str, warning: bool) {
        let number = {
            let mut state = self.state();
            state.toast_count += 1;
            state.toast = Some((state.toast_count, friendly(text), warning));
            state.toast_count
        };
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs(if warning { 15 } else { 6 })).await;
            let mut state = app.state();
            if state.toast.as_ref().is_some_and(|(id, ..)| *id == number) {
                state.toast = None;
                drop(state);
                app.render();
            }
        });
    }

    // ---- Biblioteca ----

    fn refresh(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state().loading, true) {
            return;
        }
        self.render();
        self.load_store();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            if let Err(error) = app.refresh_library().await {
                app.toast(&tr!("Não atualizei a lista: {error:#}"), true);
            }
            app.state().loading = false;
            app.render();
            app.check_updates().await;
        });
    }

    async fn refresh_library(self: &Arc<Self>) -> Result<()> {
        actions::sync_launcher(&self.task(""), &self.accounts).await;
        self.load_accounts()?;
        self.start_friends();
        self.render();
        let result = {
            let known = self.state().games.clone();
            library::sync_all(&self.accounts, &known).await?
        };
        let failed: Vec<String> = result.failures.iter().map(|(id, _)| id.clone()).collect();
        if let Some((id, message)) = result.failures.first() {
            let name = account_name(&self.accounts, id);
            self.toast(
                &tr!("A conta {name} não respondeu; mostrando a última lista. Motivo: {message}"),
                true,
            );
        }
        let games = {
            let mut state = self.state();
            state.games = keep_unreachable(&state.games, result.games, &failed);
            state.games.clone()
        };
        self.render();
        self.load_covers();
        library::save_cached(&self.cache_dir, &games)?;
        // Só um enfeite: sem ele, vale o que já se sabia.
        let _ = self.load_time().await;
        self.find_installed(Places::Known).await?;
        Ok(())
    }

    /// Procura uma versão nova do epic-rs e avisa uma vez por versão.
    async fn check_own_version(self: &Arc<Self>) {
        let Ok(http) = http_client() else { return };
        // Sem resposta, tudo segue como está; não vale incomodar.
        let found = update::newer(&http, update::BASE_URL, env!("CARGO_PKG_VERSION")).await;
        let Ok(Some(version)) = found else { return };
        let known = self.state().new_version.replace(version.clone());
        if known.as_ref() != Some(&version) {
            self.toast(
                &tr!("O epic-rs {version} já saiu. Baixe em Ajustes."),
                false,
            );
        }
    }

    async fn check_updates(self: &Arc<Self>) {
        self.check_own_version().await;
        let installed: Vec<_> = {
            let state = self.state();
            let games = state.registry.games.iter();
            games
                .filter(|(_, game)| game.complete)
                .filter_map(|(app, game)| Some((state.game(app)?.clone(), game.clone())))
                .collect()
        };
        for (entry, game) in installed {
            // Sem resposta, o jogo segue como está; não vale incomodar.
            if let Ok(update) = games::has_update(&self.accounts, &entry, &game).await {
                let mut state = self.state();
                if update {
                    state.updates.insert(entry.app_name.clone());
                } else {
                    state.updates.remove(&entry.app_name);
                }
                let start = update
                    && state.preferences.auto_update
                    && !state.declined.contains(&entry.app_name);
                drop(state);
                if start {
                    self.enqueue(&entry.app_name, Job::Update);
                }
                self.render();
            }
        }
    }

    fn load_covers(self: &Arc<Self>) {
        let (missing, size): (Vec<(String, String)>, _) = {
            let state = self.state();
            let games = state.games.iter();
            let missing = games
                .filter(|game| {
                    !game.hidden && state.cover_sizes.get(&game.app_name) != Some(&state.art.cover)
                })
                .filter_map(|game| Some((game.app_name.clone(), game.tall_image.clone()?)))
                .collect();
            (missing, state.art.cover)
        };
        for (id, url) in missing {
            let app = Arc::clone(self);
            self.runtime.spawn(async move {
                // Sem capa, a tela mostra o nome do jogo.
                if let Ok(pixels) = app.covers.load(&url, size.0, size.1).await {
                    let mut state = app.state();
                    // A janela pode ter mudado de tamanho no meio do caminho.
                    if state.art.cover == size {
                        state.cover_sizes.insert(id.clone(), size);
                        state.covers.insert(id, pixels);
                    }
                    drop(state);
                    app.render();
                }
            });
        }
    }

    /// Conta que o jogo vai usar, se a loja dele tiver conquistas.
    fn achievement_source(&self, id: &str) -> Option<(String, GameEntry)> {
        if is_itch(id) {
            return None;
        }
        let state = self.state();
        let game = state.game(id)?;
        let owners = state.owners(id);
        let (account, _) = owners.get(state.choice(id).0)?;
        Some((account.clone(), game.clone()))
    }

    /// Consulta as conquistas do jogo aberto na tela.
    fn load_achievements(self: &Arc<Self>, id: &str) {
        let Some((account, game)) = self.achievement_source(id) else {
            return;
        };
        {
            let mut state = self.state();
            let same = |(game, owner, _): &(String, String, _)| game == id && *owner == account;
            if !state.achievements.as_ref().is_some_and(same) {
                state.achievements = None;
                state.achievements_shown = ACHIEVEMENTS;
                state.achievement_icons.clear();
            }
        }
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let list = games::fetch_achievements(&app.accounts, &game, &account);
            // São um extra: sem elas, a página do jogo só não mostra a seção.
            let Ok(list) = list.await else { return };
            {
                let mut state = app.state();
                if state.selected.as_ref() != Some(&id) {
                    return;
                }
                state.achievements = Some((id, account, list));
            }
            app.render();
            app.load_achievement_icons().await;
        });
    }

    async fn load_achievement_icons(self: &Arc<Self>) {
        let missing: Vec<String> = {
            let state = self.state();
            let list = state.achievements.iter().flat_map(|(.., list)| list);
            list.take(state.achievements_shown)
                .filter_map(|item| item.icon.clone())
                .filter(|url| !state.achievement_icons.contains_key(url))
                .collect()
        };
        let mut tasks = tokio::task::JoinSet::new();
        for url in missing {
            let app = Arc::clone(self);
            tasks.spawn(async move {
                if let Ok(pixels) = app.covers.load(&url, BADGE, BADGE).await {
                    app.state().achievement_icons.insert(url, pixels);
                    app.render();
                }
            });
        }
        tasks.join_all().await;
    }

    /// Avisa das conquistas que saírem enquanto o jogo estiver aberto.
    fn watch_achievements(self: &Arc<Self>, id: &str) {
        let Some((account, game)) = self.achievement_source(id) else {
            return;
        };
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let Ok(http) = http_client() else { return };
            let base = &games::achievements_base();
            let list = async || games::fetch_achievements(&app.accounts, &game, &account).await;
            // Só o progresso, que é pequeno; a lista pode ter mais de mil itens.
            let records = async || {
                if !is_epic(&game.app_name) {
                    // A GOG só dá a lista inteira.
                    let list = list().await?.into_iter();
                    return anyhow::Ok(list.map(|item| (item.name, item.record)).collect());
                }
                let token = app.accounts.access_token(&account).await?.access_token;
                achievements::fetch_records(&http, base, &token, &account, &game.namespace).await
            };
            if list().await.is_ok_and(|list| list.is_empty()) {
                return;
            }
            // Desbloqueadas antes; `None` até a primeira resposta.
            let mut known: Option<HashSet<String>> = None;
            loop {
                let playing = app.state().playing.contains(&id);
                if let Ok(records) = records().await {
                    let unlocked = records.into_iter().filter(|(_, record)| record.unlocked);
                    let unlocked: HashSet<String> = unlocked.map(|(name, _)| name).collect();
                    let new: HashSet<&String> = match &known {
                        Some(known) => unlocked.difference(known).collect(),
                        None => HashSet::new(),
                    };
                    if !new.is_empty() {
                        // Sem os nomes não há o que avisar; tenta na próxima.
                        let Ok(list) = list().await else {
                            if !playing {
                                break;
                            }
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            continue;
                        };
                        let new = list.iter().filter(|item| new.contains(&item.name));
                        for item in new.take(5) {
                            app.announce(item).await;
                        }
                    }
                    known = Some(unlocked);
                }
                if !playing {
                    break;
                }
                // Espera a próxima consulta, ou o jogo fechar.
                for _ in 0..12 {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if !app.state().playing.contains(&id) {
                        break;
                    }
                }
            }
            if app.state().selected.as_ref() == Some(&id) {
                app.load_achievements(&id);
            }
        });
    }

    async fn announce(self: &Arc<Self>, item: &Achievement) {
        let mut image = None;
        if let Some(url) = &item.icon
            && self.covers.load(url, BADGE, BADGE).await.is_ok()
        {
            image = Some(self.covers.file(url, BADGE, BADGE));
        }
        let title = tr!("Conquista desbloqueada: {}", item.title);
        self.notify(&title, &item.description, image);
    }

    fn load_banners(self: &Arc<Self>) {
        let (missing, size) = {
            let mut state = self.state();
            let wanted: HashMap<String, String> = [
                state.hero(),
                state.selected.as_ref().and_then(|id| state.game(id)),
                state.highlighted(),
            ]
            .into_iter()
            .flatten()
            .filter_map(|game| {
                let url = game.wide_image.as_ref().or(game.tall_image.as_ref())?;
                Some((game.app_name.clone(), url.clone()))
            })
            .collect();
            state.banners.retain(|id, _| wanted.contains_key(id));
            let stale = std::mem::take(&mut state.stale_banners);
            let missing: Vec<_> = wanted
                .into_iter()
                .filter(|(id, _)| stale || !state.banners.contains_key(id))
                .collect();
            (missing, state.art.banner)
        };
        for (id, url) in missing {
            let app = Arc::clone(self);
            self.runtime.spawn(async move {
                if let Ok(pixels) = app.covers.load(&url, size.0, size.1).await {
                    let mut state = app.state();
                    if state.art.banner == size {
                        state.banners.insert(id, pixels);
                    }
                    drop(state);
                    app.render();
                }
            });
        }
    }

    /// A janela mudou para um tamanho que pede outra arte.
    fn set_art(self: &Arc<Self>, art: Art) {
        {
            let mut state = self.state();
            // As imagens antigas ficam na tela até as novas chegarem.
            state.art = art;
            state.stale_banners = true;
        }
        self.load_covers();
        self.load_banners();
    }

    fn detect(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state().detecting, true) {
            return;
        }
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let found = app.find_installed(Places::Everywhere).await;
            app.state().detecting = false;
            match found.as_deref() {
                Ok([]) => app.toast(translate("Nenhum jogo novo encontrado nos discos."), false),
                Ok(titles) => app.toast(&tr!("Encontrei: {}.", titles.join(", ")), false),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
        });
    }

    async fn find_installed(self: &Arc<Self>, places: Places) -> Result<Vec<String>> {
        let games = self.state().games.clone();
        let found = actions::detect::run(&self.task(""), &games, places).await?;
        self.load_registry();
        self.load_banners();
        self.render();
        Ok(found)
    }

    // ---- Página do jogo ----

    fn open(self: &Arc<Self>, id: &str) {
        let game = {
            let mut state = self.state();
            state.selected = Some(id.to_owned());
            state.game(id).cloned()
        };
        if let Some(window) = self.window.upgrade() {
            window.set_page(1);
        }
        self.load_banners();
        self.load_achievements(id);
        self.render();
        if let Some(game) = game {
            self.load_size(game);
        }
    }

    fn load_size(self: &Arc<Self>, game: GameEntry) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let sizes = async {
                if app.state().sizes.contains_key(&game.app_name) {
                    return;
                }
                match games::summary(&app.accounts, &game).await {
                    Ok(summary) => {
                        app.state().sizes.insert(game.app_name.clone(), summary);
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        app.state().status.insert(game.app_name.clone(), text);
                    }
                }
                app.render();
            };
            sizes.await;
        });
    }

    fn main_action(self: &Arc<Self>, id: &str) {
        let button = self.state().button(id);
        match button {
            Button::Install => self.enqueue(id, Job::Install),
            Button::Update => self.enqueue(id, Job::Update),
            Button::Play => self.play(id),
            Button::Pause | Button::Resume => self.toggle_download(id),
            Button::Queued | Button::Cancelling | Button::Playing => {}
        }
    }

    fn pick(self: &Arc<Self>, id: &str, owner: Option<i32>, proton: Option<i32>) {
        let choice = {
            let state = self.state();
            let (old_owner, old_proton) = state.choice(id);
            let index = |new: Option<i32>, old| new.and_then(|i| i.try_into().ok()).unwrap_or(old);
            let owners = state.owners(id);
            let account = owners.get(index(owner, old_owner));
            let proton = state.protons.get(index(proton, old_proton));
            match (account, proton) {
                (Some((account, _)), Some(proton)) => Choice {
                    account: account.clone(),
                    proton: proton.path.clone(),
                },
                _ => return,
            }
        };
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let saved = Registry::update(&app.state_dir, |registry| {
                registry.choices.insert(id.clone(), choice);
            });
            if let Err(error) = saved.await {
                app.toast(&format!("{error:#}"), true);
            }
            // O save de outra conta é outro.
            app.state().cloud.remove(&id);
            app.load_registry();
            app.load_achievements(&id);
            app.render();
        });
    }

    fn open_folder(self: &Arc<Self>, id: &str) {
        let path = self
            .state()
            .registry
            .games
            .get(id)
            .map(|game| game.path.clone());
        let Some(path) = path else { return };
        if let Err(error) = epic_rs::sys::open(&path) {
            self.toast(&tr!("Não consegui abrir a pasta: {error}"), true);
        }
    }

    fn choose_folder(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let dialog =
                rfd::AsyncFileDialog::new().set_title(translate("Onde instalar os jogos?"));
            let Some(folder) = dialog.pick_folder().await else {
                return;
            };
            let path = folder.path().to_owned();
            let saved = Registry::update(&app.state_dir, |registry| {
                registry.games_dir = Some(path);
            });
            if let Err(error) = saved.await {
                app.toast(&format!("{error:#}"), true);
            }
            app.load_registry();
            app.render();
        });
    }

    fn install_components(self: &Arc<Self>, id: &str) {
        {
            let mut state = self.state();
            if state.queue.get(id).is_some() || !state.playing.insert(id.to_owned()) {
                return;
            }
        }
        self.render();
        let (app, id) = (Arc::clone(self), id.to_owned());
        self.runtime.spawn(async move {
            let job = {
                let (ui, id) = (app.task(&id), id.clone());
                tokio::spawn(async move { play::components(&ui, &id).await })
            };
            let result = job.await.unwrap_or_else(|error| Err(anyhow!(error)));
            {
                let mut state = app.state();
                state.playing.remove(&id);
                state.progress.remove(&id);
            }
            match result {
                Ok(()) => app.toast(translate("Componentes instalados."), false),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.apply_rules();
            app.render();
        });
    }

    fn check_saves(self: &Arc<Self>, id: &str) {
        let account = self.selected_account(id);
        self.state()
            .cloud
            .insert(id.to_owned(), translate("Conferindo…").into());
        self.render();
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let ui = app.task("");
            let result = cloud::show(&ui, &app.accounts, &id, account, Action::Compare).await;
            let text = match result {
                Ok(situation) => save_text(situation).to_owned(),
                Err(error) => friendly(&format!("{error:#}")),
            };
            app.state().cloud.insert(id, text);
            app.render();
        });
    }

    fn selected_account(&self, id: &str) -> Option<String> {
        let state = self.state();
        let (owner, _) = state.choice(id);
        state.owners(id).get(owner).map(|(id, _)| id.clone())
    }

    fn play(self: &Arc<Self>, id: &str) {
        let account = self.selected_account(id);
        let proton = {
            let mut state = self.state();
            // Com um download em andamento os arquivos vão mudar.
            if state.queue.get(id).is_some() || !state.playing.insert(id.to_owned()) {
                return;
            }
            let (_, proton) = state.choice(id);
            state.status.remove(id);
            let proton = state.protons.get(proton);
            // Nos do launcher oficial vale o Proton que ele usou.
            proton
                .filter(|_| !state.is_official(id))
                .map(|proton| proton.name.clone())
        };
        self.apply_rules();
        self.watch_achievements(id);
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let ui = app.task(&id);
            // Numa tarefa à parte, para um pânico não deixar o jogo como aberto.
            let job = {
                let (app, id) = (Arc::clone(&app), id.clone());
                tokio::spawn(async move {
                    play::launch(&ui, &app.accounts, &id, account, proton, false).await
                })
            };
            let result = job.await.unwrap_or_else(|error| Err(anyhow!(error)));
            if let Err(error) = result {
                app.state().status.insert(id.clone(), format!("{error:#}"));
                app.toast(&format!("{error:#}"), true);
            }
            let leave = {
                let mut state = app.state();
                state.playing.remove(&id);
                state.cloud.remove(&id);
                state.leaving && state.playing.is_empty()
            };
            if leave {
                let _ = slint::quit_event_loop();
            }
            app.load_registry();
            app.apply_rules();
        });
    }

    /// Chamado pela ação quando o jogo abre e fecha.
    fn game_window(&self, open: bool) {
        let hidden = self.state().hidden;
        let _ = self.window.upgrade_in_event_loop(move |window| {
            if open {
                window.window().set_minimized(true);
            } else if !hidden {
                // No Wayland um programa não pode se restaurar; reabrir a janela pode.
                window.window().set_minimized(false);
                let _ = window.hide();
                let _ = window.show();
            }
        });
    }

    /// Outra execução pediu a janela.
    pub fn bring_back(&self) {
        {
            let mut state = self.state();
            state.leaving = false;
            state.hidden = false;
        }
        let _ = self.window.upgrade_in_event_loop(|window| {
            window.window().set_minimized(false);
            let _ = window.hide();
            let _ = window.show();
        });
    }

    // ---- Downloads ----

    fn repair(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let answer = app.ask(Question {
                title: translate(
                    "O reparo desfaz mods e outras alterações nos arquivos originais do jogo. \
                        Seus saves não são alterados. Continuar?",
                )
                .into(),
                options: vec![
                    translate("Verificar e reparar").into(),
                    translate("Cancelar").into(),
                ],
                suggested: 0,
                can_assume: false,
            });
            if matches!(answer.await, Ok(0)) {
                app.enqueue(&id, Job::Repair);
            }
        });
    }

    fn uninstall(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let Some(title) = app.state().registry.games.get(&id).map(|g| g.title.clone()) else {
                return;
            };
            let base = app.state().base(&id);
            let options: &[&str] = if base == id {
                &[
                    translate("Desinstalar e guardar os saves"),
                    translate("Desinstalar e apagar os saves deste PC"),
                    translate("Cancelar"),
                ]
            } else {
                &[translate("Desinstalar"), translate("Cancelar")]
            };
            let cancel = options.len() - 1;
            let answer = app.ask(Question {
                title: tr!("Desinstalar {title}?"),
                options: options.iter().map(|option| (*option).into()).collect(),
                suggested: 0,
                can_assume: false,
            });
            let Some(saves) = answer.await.ok().filter(|answer| *answer < cancel) else {
                return;
            };
            {
                let mut state = app.state();
                let busy = state.queue.entries().iter().any(|entry| entry.game == base);
                if state.playing.contains(&base) || busy {
                    drop(state);
                    return app.toast(translate("O jogo está aberto ou baixando."), true);
                }
                state
                    .status
                    .insert(id.clone(), translate("Desinstalando…").into());
            }
            app.render();
            let ui = app.task("");
            let result = games::uninstall(&ui, &id, saves == 1).await;
            app.state().status.remove(&id);
            match result {
                Ok(()) => {
                    let mut state = app.state();
                    state.updates.remove(&id);
                    state.cloud.remove(&id);
                    drop(state);
                    // O aviso do que sobrou na pasta é mais útil que a confirmação.
                    if ui.last_warning().is_none() {
                        app.toast(&tr!("{title} foi desinstalado."), false);
                    }
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.load_registry();
            app.render();
        });
    }

    fn enqueue(self: &Arc<Self>, id: &str, job: Job) {
        {
            let mut state = self.state();
            let title = state.game(id).map(|game| game.title.clone());
            if state.playing.contains(id) {
                return;
            }
            state.status.remove(id);
            let base = state.base(id);
            state.queue.add(id, &title.unwrap_or_default(), job);
            state.queue.belongs(id, &base);
        }
        self.pump();
        self.render();
    }

    fn toggle_download(self: &Arc<Self>, id: &str) {
        {
            let mut state = self.state();
            match state.queue.get(id).map(|entry| entry.status.clone()) {
                // Quem acompanha a tarefa marca a pausa quando ela parar de verdade.
                Some(Status::Running) => {
                    if let Some(task) = state.running.get(id) {
                        task.abort();
                    }
                }
                Some(Status::Paused | Status::Failed(_)) => state.queue.set(id, Status::Waiting),
                Some(Status::Waiting | Status::Cancelling) | None => {}
            }
        }
        self.pump();
        self.render();
    }

    fn cancel_download(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let (title, loses, keeps_game) = {
                let state = app.state();
                let Some(entry) = state.queue.get(&id) else {
                    return;
                };
                let known = state.registry.games.get(&id);
                (
                    entry.title.clone(),
                    entry.status != Status::Waiting
                        || state.progress.contains_key(&id)
                        || known.is_some_and(|game| !game.complete),
                    entry.job != Job::Install,
                )
            };
            // Sem nada baixado não há o que perder.
            if loses {
                let consequence = if keeps_game {
                    translate("O jogo continua instalado como estava.")
                } else {
                    translate("O que já foi baixado será apagado.")
                };
                let answer = app.ask(Question {
                    title: tr!("Cancelar o download de {title}? {consequence}"),
                    options: vec![
                        translate("Cancelar download").into(),
                        translate("Continuar baixando").into(),
                    ],
                    suggested: 1,
                    can_assume: false,
                });
                if !matches!(answer.await, Ok(0)) {
                    return;
                }
            }
            {
                let mut state = app.state();
                // Pode ter terminado, ou sido cancelado, durante a pergunta.
                let status = match state.queue.get(&id).map(|entry| &entry.status) {
                    None | Some(Status::Cancelling) => return,
                    Some(status) => status.clone(),
                };
                state.queue.set(&id, Status::Cancelling);
                state.declined.insert(id.clone());
                if status == Status::Running {
                    // Quem acompanha a tarefa apaga os arquivos quando ela parar.
                    if let Some(task) = state.running.get(&id) {
                        task.abort();
                    }
                    drop(state);
                    return app.render();
                }
            }
            app.render();
            app.discard(&id, &title).await;
            app.load_registry();
            app.pump();
            app.render();
        });
    }

    /// Apaga o que foi baixado e tira da fila.
    async fn discard(self: &Arc<Self>, id: &str, title: &str) {
        // Antes de o download começar o jogo nem está no registro.
        let known = match Registry::load(&self.state_dir) {
            Ok(registry) => registry.games.contains_key(id),
            Err(_) => true,
        };
        let result = if known {
            games::cancel(&self.task(""), id).await
        } else {
            Ok(())
        };
        if let Err(error) = result {
            let reason = format!("{error:#}");
            self.toast(&format!("{title}: {reason}"), true);
            self.state().queue.set(id, Status::Failed(reason));
            return;
        }
        {
            let mut state = self.state();
            state.queue.remove(id);
            state.progress.remove(id);
            state.status.remove(id);
        }
        self.toast(&tr!("Download de {title} cancelado."), false);
    }

    /// Começa o próximo da fila, se houver vez.
    fn pump(self: &Arc<Self>) {
        loop {
            let entry = {
                let mut state = self.state();
                let limit = usize::from(state.preferences.parallel);
                let open = state.waiting_for().is_none();
                state.queue.start_next(limit, open)
            };
            let Some(entry) = entry else { return };
            self.start_job(entry);
        }
    }

    /// Para e retoma os downloads conforme o horário e os jogos abertos.
    fn apply_rules(self: &Arc<Self>) {
        {
            let mut state = self.state();
            if state.waiting_for().is_some() {
                let stop: Vec<String> = state
                    .queue
                    .entries()
                    .iter()
                    .filter(|entry| entry.status == Status::Running && !entry.forced)
                    .map(|entry| entry.app.clone())
                    .collect();
                for id in stop {
                    if let Some(task) = state.running.get(&id) {
                        task.abort();
                    }
                    state.held.insert(id);
                }
            }
        }
        self.pump();
        self.render();
    }

    fn start_job(self: &Arc<Self>, entry: Entry) {
        let app = Arc::clone(self);
        let job = self.runtime.spawn({
            let entry = entry.clone();
            async move { app.run_job(&entry).await }
        });
        self.state()
            .running
            .insert(entry.app.clone(), job.abort_handle());
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = job.await;
            let id = entry.app.as_str();
            let (cancelled, held) = {
                let mut state = app.state();
                state.running.remove(id);
                let held = state.held.remove(id);
                let status = state.queue.get(id).map(|entry| &entry.status);
                (status == Some(&Status::Cancelling), held)
            };
            // Se terminou antes de parar, vale como pronto.
            if cancelled && !matches!(result, Ok(Ok(()))) {
                app.discard(id, &entry.title).await;
                app.load_registry();
                app.pump();
                return app.render();
            }
            {
                let mut state = app.state();
                match &result {
                    Ok(Ok(())) => {
                        state.queue.remove(id);
                        state.progress.remove(id);
                        state.updates.remove(id);
                        state.sizes.remove(id);
                    }
                    Ok(Err(error)) => {
                        state.queue.set(id, Status::Failed(format!("{error:#}")));
                    }
                    Err(error) if error.is_cancelled() => {
                        let status = if held {
                            Status::Waiting
                        } else {
                            Status::Paused
                        };
                        state.queue.set(id, status);
                    }
                    Err(_) => state
                        .queue
                        .set(id, Status::Failed(translate("falha interna").into())),
                }
            }
            match result {
                Ok(Ok(())) => {
                    let done = match entry.job {
                        Job::Install => translate("instalado e pronto para jogar"),
                        Job::Update => translate("atualizado"),
                        Job::Repair => translate("verificado"),
                        Job::Parts => translate("com as partes escolhidas"),
                    };
                    app.toast(&format!("{} {done}.", entry.title), false);
                    app.notify(&entry.title, &tr!("Jogo {done}."), None);
                }
                Ok(Err(error)) => {
                    app.toast(&format!("{}: {error:#}", entry.title), true);
                    app.notify(&entry.title, &tr!("O download parou: {error:#}"), None);
                }
                Err(_) => {}
            }
            app.load_registry();
            app.pump();
            app.render();
            let open = {
                let state = app.state();
                let selected = state.selected.as_deref() == Some(entry.app.as_str());
                state.game(&entry.app).filter(|_| selected).cloned()
            };
            if let Some(game) = open {
                app.load_size(game);
            }
        });
    }

    async fn run_job(self: &Arc<Self>, entry: &Entry) -> Result<()> {
        let ui = self.task(&entry.app);
        let (accounts, id) = (&self.accounts, entry.app.as_str());
        let result = match entry.job {
            Job::Install => games::install(&ui, accounts, id, None, 12).await,
            Job::Update => games::update(&ui, accounts, Some(id), false).await,
            Job::Repair => games::repair(&ui, accounts, id).await,
            Job::Parts => games::change_parts(&ui, accounts, id).await,
        };
        // A atualização de vários jogos resume os erros; o motivo está no aviso.
        match (result, ui.last_warning()) {
            (Err(_), Some(reason)) if entry.job == Job::Update => Err(anyhow!(reason)),
            (result, _) => result,
        }
    }

    // ---- Loja ----

    fn load_store(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let free =
                async { store::fetch_free(&http_client()?, store::BASE_URL, Utc::now()).await };
            match free.await {
                Ok(free) => {
                    let mut state = app.state();
                    state.free = free;
                    state.store_error = None;
                }
                // A última lista continua valendo; quem passou da data some sozinho.
                Err(error) => {
                    app.state().store_error = Some(friendly(&format!("{error:#}")));
                }
            }
            app.render();
            app.load_shop_images();
        });
    }

    fn pick_store_account(self: &Arc<Self>, index: i32) {
        {
            let mut state = self.state();
            let picked = usize::try_from(index).ok();
            let account = picked.and_then(|index| state.accounts.get(index));
            state.store_account = account.map(|(id, _)| id.clone());
        }
        self.render();
    }

    fn open_store(self: &Arc<Self>, page: &str) {
        let account = {
            let mut state = self.state();
            if std::mem::replace(&mut state.store_open, true) {
                return;
            }
            state
                .store_account()
                .map(|index| state.accounts[index].0.clone())
        };
        self.render();
        let page = if page.is_empty() {
            store::home()
        } else {
            page.to_owned()
        };
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let visit = async {
                let address = match &account {
                    Some(account) => {
                        let code = app.accounts.exchange_code(account).await?;
                        store::signed_in(&page, &code)?
                    }
                    None => page,
                };
                web_window("store", &address).await
            };
            let result = visit.await;
            app.state().store_open = false;
            match result {
                // O que foi resgatado ou comprado aparece sem precisar pedir.
                Ok(_) => app.refresh(),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    // ---- Contas ----

    /// Abre a página de login da Epic e conecta a conta quando ela terminar.
    fn login(self: &Arc<Self>) {
        match self.accounts.login_url() {
            Ok(url) => self.connect_account(login_window(url)),
            Err(error) => self.toast(&error.to_string(), true),
        }
    }

    fn login_gog(self: &Arc<Self>) {
        let gog = self.accounts.gog();
        let url = match gog.login_url() {
            Ok(url) => url,
            Err(error) => return self.toast(&format!("{error:#}"), true),
        };
        if std::mem::replace(&mut self.state().adding, true) {
            return;
        }
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let added = async {
                let Some(address) = web_window("login-gog", url.as_str()).await? else {
                    return anyhow::Ok(None);
                };
                let code = code_from(address.trim())
                    .context(tr!("a GOG respondeu num formato inesperado"))?;
                Ok(Some(gog.add(&code).await?))
            }
            .await;
            app.state().adding = false;
            match added {
                Ok(Some((id, _))) => {
                    let name = account_name(&app.accounts, &id);
                    app.toast(&tr!("Conta {} conectada.", name), false);
                    app.refresh();
                }
                Ok(None) => {}
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    /// A itch.io dá uma chave que a pessoa cria no site e cola aqui.
    fn open_itch_keys(self: &Arc<Self>) {
        if let Err(error) = epic_rs::sys::open(Path::new(itch::KEYS_URL)) {
            self.toast(&format!("{error:#}"), true);
        }
    }

    fn login_itch(self: &Arc<Self>, key: &str) {
        if std::mem::replace(&mut self.state().adding, true) {
            return;
        }
        self.render();
        let (app, key) = (Arc::clone(self), key.to_owned());
        self.runtime.spawn(async move {
            let added = app.accounts.itch().add(&key).await;
            app.state().adding = false;
            match added {
                Ok(id) => {
                    let name = account_name(&app.accounts, &id);
                    app.toast(&tr!("Conta {} conectada.", name), false);
                    app.refresh();
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    fn add_account(self: &Arc<Self>, code: &str) {
        let code = parse_code(code);
        self.connect_account(async { code.map(Some) });
    }

    /// `code` é `None` se a pessoa desistiu.
    fn connect_account(
        self: &Arc<Self>,
        code: impl Future<Output = Result<Option<String>>> + Send + 'static,
    ) {
        if std::mem::replace(&mut self.state().adding, true) {
            return;
        }
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = match code.await {
                Ok(Some(code)) => app.accounts.add(&code).await,
                Ok(None) => {
                    app.state().adding = false;
                    return app.render();
                }
                Err(error) => Err(error),
            };
            app.state().adding = false;
            match result {
                Ok(added) => {
                    let text = if added.is_new {
                        tr!("Conta {} conectada.", added.token.name())
                    } else {
                        tr!("A conta {} já estava conectada.", added.token.name())
                    };
                    let _ = app.window.upgrade_in_event_loop(|window| {
                        window.set_code(SharedString::default());
                    });
                    app.toast(&text, !added.is_new);
                    app.refresh();
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    fn sign_out(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let name = account_name(&app.accounts, &id);
            let answer = app.ask(Question {
                title: tr!("Sair da conta {name}? Os jogos instalados e os saves continuam no PC."),
                options: vec![
                    translate("Sair da conta").into(),
                    translate("Cancelar").into(),
                ],
                suggested: 1,
                can_assume: false,
            });
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let removed = if is_gog(&id) {
                app.accounts.gog().remove(&id).await.map(|()| Removal::Done)
            } else if is_itch(&id) {
                app.accounts.itch().remove(&id).map(|()| Removal::Done)
            } else {
                app.accounts.remove(&id).await
            };
            match removed {
                Ok(Removal::Done) => app.toast(&tr!("Você saiu da conta {name}."), false),
                Ok(Removal::LocalOnly) => app.toast(
                    translate("Conta removida deste PC, mas a Epic não confirmou o fim da sessão."),
                    true,
                ),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.refresh();
        });
    }

    fn make_default(self: &Arc<Self>, id: &str) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let result = app.accounts.set_default(&id).await;
            match result.and_then(|()| app.load_accounts()) {
                // A lista de amigos acompanha a conta padrão.
                Ok(()) => app.start_friends(),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    async fn ask(self: &Arc<Self>, question: Question) -> Result<usize> {
        let (sender, receiver) = oneshot::channel();
        {
            let mut state = self.state();
            if state.questions.is_empty() {
                state.couch.choice = question.suggested;
            }
            state.questions.push_back((question, sender));
        }
        // A pergunta precisa ser vista mesmo com a janela fechada ou minimizada.
        if !self.window_visible() {
            self.bring_back();
        }
        self.render();
        receiver.await.context(tr!("a pergunta ficou sem resposta"))
    }

    fn window_visible(&self) -> bool {
        !self.state().hidden
    }

    // ---- Pintura ----

    fn render(self: &Arc<Self>) {
        // Vários pedidos seguidos viram uma pintura só.
        if self.painting.swap(true, Ordering::AcqRel) {
            return;
        }
        let app = Arc::clone(self);
        let scheduled = self.window.upgrade_in_event_loop(move |window| {
            app.painting.store(false, Ordering::Release);
            app.paint(&window);
        });
        if scheduled.is_err() {
            self.painting.store(false, Ordering::Release);
        }
    }

    fn paint(self: &Arc<Self>, window: &Window) {
        self.note_page(window);
        let state = self.state();
        let size = window.window().size();
        let art = if size.width >= LARGE_WINDOW {
            LARGE
        } else {
            SMALL
        };
        if art != state.art {
            drop(state);
            self.set_art(art);
            return self.render();
        }
        paint_origin(&state, window);
        let all = state
            .games
            .iter()
            .filter(|game| !game.hidden && state.origin.accepts(game));
        let installed = all
            .clone()
            .filter(|game| state.is_installed(&game.app_name))
            .count();
        window.set_total(tr!("Todos {}", all.count()).into());
        window.set_total_installed(tr!("Instalados {installed}").into());
        window.set_only_installed(state.installed_only);
        window.set_detecting(state.detecting);
        let grid: Vec<GameItem> = state
            .visible()
            .into_iter()
            .map(|game| game_item(&state, game))
            .collect();
        let pick = |wanted: &dyn Fn(&GameItem) -> bool| -> Vec<GameItem> {
            grid.iter().filter(|item| wanted(item)).cloned().collect()
        };
        let mut list = Vec::new();
        for (title, items) in [
            (translate("FAVORITOS"), pick(&|item| item.favorite)),
            (
                translate("INSTALADOS"),
                pick(&|item| item.installed && !item.favorite),
            ),
            (
                translate("NA SUA CONTA"),
                pick(&|item| !item.installed && !item.favorite),
            ),
        ] {
            if !items.is_empty() {
                list.push(GameItem {
                    title: title.into(),
                    header: true,
                    ..GameItem::default()
                });
                list.extend(items);
            }
        }
        sync(window.get_list(), list, |model| window.set_list(model));
        sync(window.get_games(), grid, |model| window.set_games(model));
        window.set_hero(hero(&state).unwrap_or_default());
        let addons = match &state.selected {
            Some(id) => state.addons(id).map(|game| addon(&state, game)).collect(),
            None => Vec::new(),
        };
        sync(window.get_addons(), addons, |model| {
            window.set_addons(model)
        });
        let list = match (&state.achievements, &state.selected) {
            (Some((id, _, list)), Some(selected)) if id == selected => list.as_slice(),
            _ => &[],
        };
        let done = list.iter().filter(|item| item.record.unlocked).count();
        window.set_achievements_done(tr!("{done} de {}", list.len()).into());
        window.set_achievements_share(done as f32 / list.len().max(1) as f32);
        window.set_achievements_left(list.len() > state.achievements_shown);
        let shown = list.iter().take(state.achievements_shown);
        let shown = shown.map(|item| achievement_item(&state, item)).collect();
        sync(window.get_achievements(), shown, |model| {
            window.set_achievements(model);
        });
        sync(window.get_downloads(), downloads(&state), |model| {
            window.set_downloads(model);
        });

        let accounts = state.accounts.iter().map(|(id, name)| AccountItem {
            id: id.into(),
            name: name.into(),
            initial: name
                .to_uppercase()
                .chars()
                .take(1)
                .collect::<String>()
                .into(),
            games: {
                let games = state.games.iter();
                let count = games.filter(|g| !g.hidden && g.owners.contains(id)).count();
                match count {
                    1 => translate("1 jogo").into(),
                    _ => tr!("{count} jogos").into(),
                }
            },
            is_default: Some(id) == state.default_account.as_ref(),
            is_epic: is_epic(id),
        });
        sync(window.get_accounts(), accounts.collect(), |model| {
            window.set_accounts(model);
        });
        window.set_signed_out(state.accounts.is_empty());
        shop::paint(&state, window);
        friends::paint(&state, window);
        appearance::paint(&state, window);
        window.set_account_summary(
            match state.accounts.as_slice() {
                [] => translate("Entrar").to_owned(),
                [(_, name)] => name.clone(),
                accounts => tr!("{} contas", accounts.len()),
            }
            .into(),
        );
        let preferences = &state.preferences;
        let groups = Group::list(preferences);
        let index = groups.iter().position(|group| *group == state.group);
        let labels = groups.iter().map(|group| group.label().into()).collect();
        sync(window.get_groups(), labels, |model| {
            window.set_groups(model)
        });
        window.set_group_index(i32::try_from(index.unwrap_or(0)).unwrap_or(0));
        let index = SORTS.iter().position(|sort| *sort == preferences.sort);
        window.set_sort_index(i32::try_from(index.unwrap_or(0)).unwrap_or(0));
        window.set_auto_update(preferences.auto_update);
        window.set_new_version(state.new_version.as_deref().unwrap_or_default().into());
        let names = std::iter::once(translate("O do sistema"))
            .chain(Language::ALL.map(Language::name))
            .map(Into::into)
            .collect();
        sync(window.get_languages(), names, |model| {
            window.set_languages(model);
        });
        let chosen = Language::ALL
            .iter()
            .position(|language| Some(*language) == preferences.language);
        let chosen = chosen.map_or(0, |index| index + 1);
        window.set_language_index(i32::try_from(chosen).unwrap_or(0));
        window.set_close_to_tray(preferences.close_to_tray);
        window.set_has_tray(state.tray);
        window.set_notifications(preferences.notifications);
        window.set_autostart(state.autostart);
        window.set_pause_while_playing(preferences.pause_while_playing);
        let limit = preferences.speed_limit / 1_000_000;
        let index = SPEEDS.iter().position(|speed| *speed == limit);
        window.set_speed_index(i32::try_from(index.unwrap_or(0)).unwrap_or(0));
        window.set_parallel_index(i32::from(preferences.parallel.clamp(1, 3)) - 1);
        window.set_hour_from(i32::from(preferences.download_from));
        window.set_hour_until(i32::from(preferences.download_until));
        window.set_loading(state.loading);
        window.set_adding(state.adding);

        if let Some(id) = &state.selected {
            let (owner, proton) = state.choice(id);
            let owners = state.owners(id);
            let names = owners.iter().map(|(_, name)| name.into()).collect();
            sync(window.get_owners(), names, |model| window.set_owners(model));
            let names = state.protons.iter().map(|p| p.name.as_str().into());
            sync(window.get_protons(), names.collect(), |model| {
                window.set_protons(model);
            });
            window.set_owner_index(i32::try_from(owner).unwrap_or(0));
            window.set_proton_index(i32::try_from(proton).unwrap_or(0));
            window.set_detail(detail(&state, id));
        }

        let (text, warning) = state
            .toast
            .as_ref()
            .map_or(("", false), |(_, text, warning)| (text.as_str(), *warning));
        window.set_toast(text.into());
        window.set_toast_warning(warning);

        if let Some((question, _)) = state.questions.front() {
            let options = question.options.iter().map(SharedString::from).collect();
            sync(window.get_options(), options, |model| {
                window.set_options(model);
            });
            window.set_suggested(i32::try_from(question.suggested).unwrap_or(0));
            window.set_question(question.title.as_str().into());
        } else {
            window.set_question(SharedString::default());
        }
        // Por último: as listas dele vêm do que a janela já mostra.
        couch::paint(&state, window);
        forget_unused_images();
    }
}

fn game_item(state: &State, game: &GameEntry) -> GameItem {
    let id = &game.app_name;
    let cover = state.covers.get(id).map(image);
    let badge = match state.button(id) {
        Button::Update => translate("Atualização disponível").to_owned(),
        Button::Queued => translate("Na fila").to_owned(),
        Button::Cancelling => translate("Cancelando").to_owned(),
        Button::Playing => translate("Em execução").to_owned(),
        Button::Resume => translate("Pausado").to_owned(),
        Button::Pause => tr!("Baixando {:.0}%", fraction(state, id) * 100.0),
        Button::Install | Button::Play => String::new(),
    };
    GameItem {
        id: id.into(),
        title: game.title.as_str().into(),
        has_cover: cover.is_some(),
        cover: cover.unwrap_or_default(),
        installed: state.is_installed(id),
        badge: badge.into(),
        header: false,
        favorite: state.preferences.favorites.contains(id),
        downloading: state.queue.get(id).is_some(),
        progress: fraction(state, id),
    }
}

fn hero(state: &State) -> Option<Hero> {
    let game = state.hero()?;
    let id = &game.app_name;
    let button = state.button(id);
    let version = state
        .registry
        .games
        .get(id)
        .map(|game| game.version.as_str())
        .filter(|version| version.len() <= 24)
        .map_or_else(String::new, |version| tr!("  ·  versão {version}"));
    let banner = state.banners.get(id).map(image);
    Some(Hero {
        id: id.into(),
        title: game.title.as_str().into(),
        caption: if state.registry.last_played.contains_key(id) {
            translate("CONTINUAR JOGANDO")
        } else {
            translate("PRONTO PARA JOGAR")
        }
        .into(),
        line: match state.time(id) {
            0 => tr!("Instalado{version}"),
            time => tr!("{} de jogo{version}", played(time)),
        }
        .into(),
        button: button.label().into(),
        button_enabled: button.enabled(),
        has_banner: banner.is_some(),
        banner: banner.unwrap_or_default(),
    })
}

/// As escolhas de loja e de conta da biblioteca.
fn paint_origin(state: &State, window: &Window) {
    let origin = &state.origin;
    let names = std::iter::once(translate("Todas as plataformas"))
        .chain(Platform::ALL.map(Platform::name))
        .map(Into::into)
        .collect();
    sync(window.get_platforms(), names, |model| {
        window.set_platforms(model);
    });
    let index = Platform::ALL
        .iter()
        .position(|platform| Some(*platform) == origin.platform);
    window.set_platform_index(index.map_or(0, |index| index as i32 + 1));
    let accounts = origin.accounts(&state.accounts);
    let names = std::iter::once(translate("Todas as contas"))
        .chain(accounts.iter().map(|(_, name)| name.as_str()))
        .map(Into::into)
        .collect();
    sync(window.get_account_names(), names, |model| {
        window.set_account_names(model);
    });
    let index = accounts
        .iter()
        .position(|(id, _)| Some(id) == origin.account.as_ref());
    window.set_account_index(index.map_or(0, |index| index as i32 + 1));
    window.set_platform_empty(accounts.is_empty());
}

fn store_item(state: &State, game: &FreeGame, now: DateTime<Utc>) -> StoreItem {
    let date = |date: DateTime<Utc>| date.with_timezone(&Local).format(i18n::soon());
    let image = game
        .image
        .as_ref()
        .and_then(|url| state.store_images.get(url))
        .map(image);
    StoreItem {
        id: "".into(),
        price: "".into(),
        before: "".into(),
        discount: "".into(),
        title: game.title.as_str().into(),
        line: if game.is_open(now) {
            tr!("Grátis até {}", date(game.end))
        } else {
            tr!("De graça a partir de {}", date(game.start))
        }
        .into(),
        page: game.page.as_str().into(),
        owned: state.games.iter().any(|g| g.namespace == game.namespace),
        has_image: image.is_some(),
        image: image.unwrap_or_default(),
    }
}

fn downloads(state: &State) -> Vec<DownloadItem> {
    let mut entries: Vec<&Entry> = state.queue.entries().iter().collect();
    // O que está baixando aparece primeiro, também no rodapé.
    entries.sort_by_key(|entry| entry.status != Status::Running);
    entries
        .into_iter()
        .map(|entry| DownloadItem {
            id: entry.app.as_str().into(),
            title: entry.title.as_str().into(),
            detail: download_text(state, entry).into(),
            progress: fraction(state, &entry.app),
            running: entry.status == Status::Running,
            waiting: entry.status == Status::Waiting,
            blocked: entry.status == Status::Waiting
                && !entry.forced
                && state.waiting_for().is_some(),
            cancelling: entry.status == Status::Cancelling,
            cover: state.covers.get(&entry.app).map(image).unwrap_or_default(),
        })
        .collect()
}

fn fraction(state: &State, id: &str) -> f32 {
    state.progress.get(id).map_or(0.0, |(progress, _)| {
        (progress.done as f64 / progress.total.max(1) as f64) as f32
    })
}

fn download_text(state: &State, entry: &Entry) -> String {
    let progress = state.progress.get(&entry.app);
    match &entry.status {
        Status::Waiting => match state.waiting_for().filter(|_| !entry.forced) {
            Some(reason) => reason,
            None => translate("Na fila").into(),
        },
        Status::Cancelling => translate("Cancelando…").into(),
        Status::Failed(reason) => friendly(reason),
        Status::Paused => match progress {
            Some((progress, _)) => tr!("Pausado  ·  {}", describe(*progress, 0.0)),
            None => translate("Pausado").into(),
        },
        Status::Running => match progress {
            Some((progress, _)) if progress.done >= progress.total => {
                translate("Finalizando…").into()
            }
            Some((progress, speed)) => describe(*progress, speed.rate()),
            None => translate("Preparando…").into(),
        },
    }
}

fn achievement_item(state: &State, item: &Achievement) -> AchievementItem {
    let icon = item.icon.as_ref();
    let icon = icon.and_then(|url| state.achievement_icons.get(url));
    let record = &item.record;
    let detail = match record.date {
        Some(date) if record.unlocked => {
            let date = date.with_timezone(&Local);
            tr!("Desbloqueada em {}", date.format(i18n::date()))
        }
        _ if record.unlocked => translate("Desbloqueada").into(),
        _ if record.progress >= 0.01 => tr!("{:.0}% feito", record.progress * 100.0),
        _ if item.rarity > 0.0 => tr!("{:.0}% dos jogadores têm", item.rarity),
        _ => String::new(),
    };
    AchievementItem {
        title: item.title.as_str().into(),
        description: item.description.as_str().into(),
        detail: detail.into(),
        unlocked: record.unlocked,
        has_icon: icon.is_some(),
        icon: icon.map(image).unwrap_or_default(),
    }
}

fn addon(state: &State, game: &GameEntry) -> AddonItem {
    let id = &game.app_name;
    let button = state.button(id);
    let base = state.base(id);
    let status = match state.queue.get(id) {
        Some(entry) => download_text(state, entry),
        None if state.is_official(&base) => translate("Quem cuida é o launcher oficial.").into(),
        None if !state.is_installed(&base) => translate("Instale o jogo primeiro.").into(),
        None if button == Button::Update => translate("Há uma versão nova.").into(),
        None if state.is_installed(id) => translate("Instalado").into(),
        None => String::new(),
    };
    AddonItem {
        id: id.into(),
        title: game.title.as_str().into(),
        status: status.into(),
        installed: state.is_installed(id) && state.queue.get(id).is_none(),
        // Não há o que "jogar" num complemento.
        button: if button == Button::Play {
            ""
        } else {
            button.label()
        }
        .into(),
        enabled: button.enabled() && state.is_installed(&base) && !state.is_official(&base),
        can_cancel: state
            .queue
            .get(id)
            .is_some_and(|entry| entry.status != Status::Cancelling),
    }
}

/// Nos testes da janela, `EPIC_RS_STORE` aponta para uma loja de mentira.
fn load_time(cache_dir: &Path) -> EpicTime {
    fs::read(cache_dir.join(TIME_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn detail(state: &State, id: &str) -> Detail {
    let installed = state.registry.games.get(id).filter(|game| game.complete);
    let title = state.game(id).map_or_else(
        || installed.map(|game| game.title.clone()).unwrap_or_default(),
        |game| game.title.clone(),
    );
    let button = state.button(id);
    let download = state.queue.get(id);
    let status = match (download, button) {
        (Some(entry), _) => download_text(state, entry),
        (None, Button::Update) => translate("Há uma versão nova deste jogo.").into(),
        _ => state
            .status
            .get(id)
            .map(|text| friendly(text))
            .unwrap_or_default(),
    };
    let size_text = match state.sizes.get(id) {
        Some(games::Summary {
            installed: disk, ..
        }) if installed.is_some() => disk.map(size).unwrap_or_default(),
        Some(games::Summary {
            download,
            installed: Some(disk),
            ..
        }) => tr!("baixa {}, ocupa {}", size(*download), size(*disk)),
        Some(games::Summary { download, .. }) => tr!("baixa {}", size(*download)),
        None => "…".into(),
    };
    let folder = state.registry.games.get(id).map_or_else(
        || {
            let base = state.registry.games_dir.clone();
            let base = base.or_else(|| config::default_games_dir().ok());
            base.unwrap_or_default().join(folder_name(&title, id))
        },
        |game| game.path.clone(),
    );
    let banner = state.banners.get(id).map(image);
    let official = state.is_official(id);
    Detail {
        id: id.into(),
        title: title.into(),
        has_banner: banner.is_some(),
        banner: banner.unwrap_or_default(),
        button: button.label().into(),
        button_enabled: button.enabled(),
        button_play: matches!(button, Button::Play | Button::Playing),
        play_anyway: button == Button::Update,
        installed: installed.is_some(),
        official,
        paused: button == Button::Resume,
        can_maintain: matches!(button, Button::Play | Button::Update),
        has_components: installed.is_some()
            && state.sizes.get(id).is_some_and(|it| it.has_components),
        has_parts: installed.is_some() && state.sizes.get(id).is_some_and(|it| it.has_parts),
        can_move: !state.registry.games.contains_key(id) && download.is_none(),
        status: status.into(),
        version: installed
            .map(|game| game.version.clone())
            .unwrap_or_default()
            .into(),
        size: size_text.into(),
        folder: folder.display().to_string().into(),
        favorite: state.preferences.favorites.contains(id),
        time: played(state.time(id)).into(),
        has_collections: !state.preferences.collections.is_empty(),
        collections: {
            let all = state.preferences.collections.iter();
            let names: Vec<&str> = all
                .filter(|(_, games)| games.contains(id))
                .map(|(name, _)| name.as_str())
                .collect();
            if names.is_empty() {
                translate("Nenhuma").into()
            } else {
                names.join(", ").into()
            }
        },
        saves: state
            .cloud
            .get(id)
            .map_or(
                match state.game(id) {
                    Some(game) if !game.cloud_saves => {
                        translate("Este jogo não guarda saves na nuvem.")
                    }
                    _ => translate("Sincronizados ao abrir e ao fechar."),
                },
                String::as_str,
            )
            .into(),
        has_progress: download.is_some(),
        can_cancel: download.is_some_and(|entry| entry.status != Status::Cancelling),
        progress: fraction(state, id),
    }
}

fn save_text(situation: Situation) -> &'static str {
    match situation {
        Situation::Unsupported => translate("Este jogo não guarda saves na nuvem."),
        Situation::NeverOpened => translate("Serão baixados quando você abrir o jogo."),
        Situation::Compared(state) => match state {
            SaveState::NoCloud => translate("Nenhum save ainda."),
            SaveState::UpToDate => translate("Iguais neste PC e na nuvem."),
            SaveState::CloudNewer => {
                translate("Os da nuvem são mais novos; serão baixados ao abrir.")
            }
            SaveState::LocalNewer => {
                translate("Os deste PC são mais novos; serão enviados ao fechar o jogo.")
            }
            SaveState::Conflict => translate("Diferentes; você escolhe qual usar ao abrir o jogo."),
        },
    }
}

thread_local! {
    /// Imagens da última pintura: pixels, imagem e se foi usada nesta.
    static IMAGES: RefCell<HashMap<*const u8, (Pixels, Image, bool)>> = RefCell::default();
}

/// A mesma imagem em todas as pinturas, para não subir de novo à placa de vídeo.
fn image(pixels: &Pixels) -> Image {
    // Guardar os pixels junto impede que outro buffer reaproveite o endereço.
    IMAGES.with_borrow_mut(|images| {
        let entry = images
            .entry(pixels.as_bytes().as_ptr())
            .or_insert_with(|| (pixels.clone(), Image::from_rgb8(pixels.clone()), true));
        entry.2 = true;
        entry.1.clone()
    })
}

/// Libera o que a pintura que terminou não usou.
fn forget_unused_images() {
    IMAGES.with_borrow_mut(|images| {
        images.retain(|_, (_, _, used)| std::mem::replace(used, false));
    });
}

/// `None` se a pessoa fechou sem entrar.
async fn login_window(url: reqwest::Url) -> Result<Option<String>> {
    let page = web_window("login", url.as_str()).await?;
    page.map(|page| parse_code(&page)).transpose()
}

/// Roda o navegador, que é um programa ao lado deste. Devolve o que ele escreveu,
/// ou `None` se a pessoa fechou a janela antes do fim.
async fn web_window(mode: &str, address: &str) -> Result<Option<String>> {
    let name = format!("epic-rs-web{}", std::env::consts::EXE_SUFFIX);
    let program = std::env::current_exe()?.with_file_name(name);
    let mut child = tokio::process::Command::new(program)
        .arg(mode)
        // Sem isto a página fica em branco em algumas placas NVIDIA.
        .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // No Windows vem por aqui o que falta para abrir.
        .stderr(if cfg!(windows) {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true)
        .spawn()
        .context(tr!(
            "não consegui abrir a janela da Epic; instale o epic-rs de novo"
        ))?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(format!("{address}\n").as_bytes()).await?;
    }
    let output = child.wait_with_output().await?;
    match output.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned())),
        Some(2) => Ok(None),
        _ => {
            let reason = String::from_utf8_lossy(&output.stderr);
            let reason = reason.lines().next().unwrap_or_default().trim().to_owned();
            let reason = epic_rs::i18n::translate_any(&reason);
            Err(if reason.is_empty() {
                anyhow!(tr!("a janela da Epic fechou com erro"))
            } else {
                anyhow!(tr!("a janela da Epic não abriu: {reason}"))
            })
        }
    }
}

/// Altera só as linhas que mudaram, para a rolagem e o foco não pularem.
fn sync<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    new: Vec<T>,
    replace: impl FnOnce(ModelRc<T>),
) {
    let Some(model) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return replace(ModelRc::new(VecModel::from(new)));
    };
    while model.row_count() > new.len() {
        model.remove(model.row_count() - 1);
    }
    for (index, item) in new.into_iter().enumerate() {
        match model.row_data(index) {
            None => model.push(item),
            Some(old) if old != item => model.set_row_data(index, item),
            Some(_) => {}
        }
    }
}

/// As mensagens de uma ação, ligadas ao jogo dela.
struct TaskUi {
    app: Arc<App>,
    /// Vazio quando a ação não é de um jogo.
    id: String,
    warning: Mutex<Option<String>>,
}

impl TaskUi {
    fn last_warning(&self) -> Option<String> {
        self.warning.lock().ok()?.take()
    }
}

impl Ui for TaskUi {
    fn note(&self, text: &str) {
        if !self.id.is_empty() {
            let mut state = self.app.state();
            state.status.insert(self.id.clone(), text.to_owned());
        }
        self.app.render();
    }

    fn warn(&self, text: &str) {
        if let Ok(mut warning) = self.warning.lock() {
            *warning = Some(text.to_owned());
        }
        self.app.toast(text, true);
    }

    fn progress(&self, progress: Progress) {
        {
            let mut state = self.app.state();
            let (last, speed) = state
                .progress
                .entry(self.id.clone())
                .or_insert_with(|| (progress, Speed::default()));
            *last = progress;
            speed.add(Instant::now(), progress.done);
        }
        self.app.render();
    }

    fn playing(&self, open: bool) {
        // O aviso de preparação já não vale.
        self.app.state().status.remove(&self.id);
        self.app.game_window(open);
    }

    async fn choose(&self, question: Question) -> Result<usize> {
        self.app.ask(question).await
    }
}
