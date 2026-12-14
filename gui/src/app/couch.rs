//! Liga o controle e o Big Picture à janela.

use std::cell::Cell;

use epic_rs::i18n::translate;
use slint::{
    ComponentHandle, Global, LogicalPosition, Model,
    platform::{PointerEventButton, WindowEvent},
    winit_030::{EventResult, WinitWindowAccessor, winit},
};

use super::{
    App, Arc, GameEntry, Reverse, State, Window, game_item,
    menu::{self, PICKER},
    shop, sync,
};
use crate::{
    big::{Big, Command, KEYS, Screen, Shelf, Sizes},
    gamepad::{self, Action, Way},
    ui::{BigPicture as Page, Friends as FriendsPage, Shop as ShopPage},
};

/// Jogos em "Continuar jogando".
const SHELF: usize = 12;
/// Pontos da tela por passo, com o analógico todo inclinado.
const POINTER_SPEED: f32 = 18.0;
const SCROLL_SPEED: f32 = 26.0;
/// Abas da janela, na ordem de LB e RB.
const TABS: [i32; 6] = [0, 4, 7, 2, 3, 5];

#[derive(Default)]
pub struct Couch {
    pub open: bool,
    /// A janela era tela cheia antes?
    was_fullscreen: bool,
    pub nav: Big,
    /// Opção marcada numa pergunta.
    pub choice: usize,
}

thread_local! {
    static FOCUSED: Cell<bool> = const { Cell::new(true) };
}

impl State {
    /// Os jogados por último, e depois os outros instalados.
    fn shelf(&self) -> Vec<&GameEntry> {
        let mut games: Vec<&GameEntry> = self
            .games
            .iter()
            .filter(|game| !game.hidden && self.is_installed(&game.app_name))
            .collect();
        games.sort_by_key(|game| Reverse(self.registry.last_played.get(&game.app_name)));
        games.truncate(SHELF);
        games
    }

    /// O jogo marcado no Big Picture, que dá a imagem de fundo.
    pub(super) fn highlighted(&self) -> Option<&GameEntry> {
        let nav = &self.couch.nav;
        if !self.couch.open {
            return None;
        }
        match nav.screen {
            Screen::Home => self.shelf().get(nav.shelf).copied(),
            Screen::Library | Screen::Search => self.visible().get(nav.cell).copied(),
            Screen::Game | Screen::Achievements => self.game(self.selected.as_ref()?),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn connect_couch(self: &Arc<Self>, window: &Window) {
        let app = Arc::clone(self);
        Page::get(window).on_enter(move || app.toggle_big_picture());
        let app = Arc::clone(self);
        window
            .window()
            .on_winit_window_event(move |_, event| app.window_event(event));
        let app = Arc::clone(self);
        gamepad::listen(move |action| {
            let app = Arc::clone(&app);
            let _ = slint::invoke_from_event_loop(move || app.act(action));
        });
    }

    /// O teclado faz o mesmo que o controle no Big Picture; F11 entra e sai.
    fn window_event(self: &Arc<Self>, event: &winit::event::WindowEvent) -> EventResult {
        use winit::{
            event::{ElementState, WindowEvent as Event},
            keyboard::{Key, NamedKey},
        };
        let event = match event {
            Event::Focused(focused) => {
                FOCUSED.set(*focused);
                return EventResult::Propagate;
            }
            Event::KeyboardInput { event, .. } if event.state == ElementState::Pressed => event,
            _ => return EventResult::Propagate,
        };
        if event.logical_key == Key::Named(NamedKey::F11) {
            if !event.repeat {
                self.toggle_big_picture();
            }
            return EventResult::PreventDefault;
        }
        let action = match &event.logical_key {
            Key::Named(NamedKey::Escape) => Action::Back,
            _ if !self.state().couch.open => return EventResult::Propagate,
            Key::Named(NamedKey::ArrowUp) => Action::Go(Way::Up),
            Key::Named(NamedKey::ArrowDown) => Action::Go(Way::Down),
            Key::Named(NamedKey::ArrowLeft) => Action::Go(Way::Left),
            Key::Named(NamedKey::ArrowRight) => Action::Go(Way::Right),
            // Com um teclado de verdade, Enter envia a mensagem.
            Key::Named(NamedKey::Enter) if self.writing() => Action::Search,
            Key::Named(NamedKey::Enter) => Action::Accept(true),
            Key::Named(NamedKey::Tab) => Action::Filter,
            key => {
                self.typed(key);
                // Atrás do Big Picture há uma janela normal, que também ouviria.
                return EventResult::PreventDefault;
            }
        };
        if !self.state().couch.open {
            return EventResult::Propagate;
        }
        self.act(action);
        EventResult::PreventDefault
    }

    /// Escrever em qualquer tela do Big Picture já começa a busca.
    fn typed(self: &Arc<Self>, key: &winit::keyboard::Key) {
        use winit::keyboard::{Key, NamedKey};
        {
            let state = self.state();
            let busy = !state.questions.is_empty() || PICKER.with_borrow(Option::is_some);
            if busy || state.hidden || !state.playing.is_empty() {
                return;
            }
        }
        match key {
            Key::Named(NamedKey::Backspace) => self.obey(Some(Command::Erase)),
            Key::Named(NamedKey::Space) => self.obey(Some(Command::Type(' '))),
            Key::Character(text) if self.writing() => {
                for letter in text.chars() {
                    self.obey(Some(Command::Type(letter)));
                }
            }
            Key::Character(text) if text.chars().all(char::is_alphanumeric) => {
                self.state().couch.nav.search();
                for letter in text.chars() {
                    self.obey(Some(Command::Type(letter)));
                }
            }
            _ => return,
        }
        self.render();
    }

    pub(super) fn toggle_big_picture(self: &Arc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let full = window.window().is_fullscreen();
        let (fullscreen, clear) = {
            let mut state = self.state();
            let couch = &mut state.couch;
            couch.open = !couch.open;
            if couch.open {
                couch.was_fullscreen = full;
                (true, couch.nav.home())
            } else {
                (couch.was_fullscreen, couch.nav.home())
            }
        };
        window.window().set_fullscreen(fullscreen);
        PICKER.set(None);
        if window.get_page() != 6 {
            self.drop_offers();
        }
        self.obey(clear);
        self.load_banners();
        self.render();
    }

    fn act(self: &Arc<Self>, action: Action) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        {
            let state = self.state();
            // Com um jogo aberto, o controle é dele.
            if state.hidden || !state.playing.is_empty() || !FOCUSED.get() {
                return;
            }
        }
        if action == Action::BigPicture {
            return self.toggle_big_picture();
        }
        if self.state().couch.open {
            self.act_big(action);
        } else {
            self.act_pointer(&window, action);
        }
    }

    fn sizes(&self, state: &State) -> Sizes {
        let Some(window) = self.window.upgrade() else {
            return Sizes::default();
        };
        let page = Page::get(&window);
        let count = |value: i32| usize::try_from(value).unwrap_or(0);
        Sizes {
            shelf: state.shelf().len(),
            library: state.visible().len(),
            columns: count(page.get_columns()).max(1),
            buttons: match state.couch.nav.screen {
                Screen::Offer => menu::offer_buttons(&window).len(),
                _ => menu::game_buttons(&window).len(),
            },
            tabs: ShopPage::get(&window).get_tabs().row_count(),
            filters: menu::filters(&window).len(),
            offers: shop::cards(state).len(),
            sections: menu::SECTIONS.len(),
            rows: menu::rows(state, &window).len(),
            scroll: count(page.get_scroll_max()),
        }
    }

    /// Um jogo que a pessoa já tem, aberto a partir da loja.
    pub(super) fn show_owned(self: &Arc<Self>, id: &str) {
        self.drop_offers();
        self.open(id);
        self.state().couch.nav.show_game();
    }

    /// Uma conversa está aberta e nenhuma pergunta a cobre?
    fn writing(&self) -> bool {
        let state = self.state();
        state.couch.open
            && state.couch.nav.screen == Screen::Chat
            && state.questions.is_empty()
            && PICKER.with_borrow(Option::is_none)
    }

    pub(super) fn show_chat(self: &Arc<Self>, id: &str) {
        self.open_chat(id);
        self.state().couch.nav.show_chat();
    }

    pub(super) fn other_offer(self: &Arc<Self>, id: &str) {
        self.open_offer(id);
        self.state().couch.nav.show_offer();
    }

    /// Uma lista do próprio Big Picture aberta por cima. Falso se não há nenhuma.
    fn act_picker(self: &Arc<Self>, window: &Window, action: Action) -> bool {
        let Some(mut picker) = PICKER.take() else {
            return false;
        };
        let last = picker.options.len().saturating_sub(1);
        match action {
            Action::Go(Way::Up) => picker.index = picker.index.saturating_sub(1),
            Action::Go(Way::Down) => picker.index = (picker.index + 1).min(last),
            Action::Accept(true) => {
                // Pode abrir outra lista, então esta já saiu.
                let index = i32::try_from(picker.index).unwrap_or(0);
                (picker.run)(self, window, index);
                return true;
            }
            Action::Back | Action::Menu => return true,
            _ => {}
        }
        PICKER.set(Some(picker));
        true
    }

    fn act_big(self: &Arc<Self>, action: Action) {
        let question = {
            let mut state = self.state();
            let options = state.questions.front().map(|(q, _)| q.options.len());
            if let Some(options) = options {
                let choice = &mut state.couch.choice;
                match action {
                    Action::Go(Way::Up) => *choice = choice.saturating_sub(1),
                    Action::Go(Way::Down) => *choice = (*choice + 1).min(options.saturating_sub(1)),
                    Action::Accept(true) => {
                        let choice = std::mem::take(choice);
                        state.answer(choice);
                    }
                    _ => {}
                }
            }
            options.is_some()
        };
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if question || self.act_picker(&window, action) {
            return self.render();
        }
        if action == Action::Filter {
            if self.state().couch.nav.screen == Screen::Library {
                menu::pick_origin(&window);
            }
            return self.render();
        }
        let command = {
            let mut state = self.state();
            let sizes = self.sizes(&state);
            let nav = &mut state.couch.nav;
            match action {
                Action::Go(way) => nav.go(way, sizes),
                Action::Tab(step) => nav.step(step, sizes),
                Action::Accept(true) => nav.accept(sizes),
                Action::Back => nav.back(),
                Action::Search => nav.search(),
                Action::Menu => nav.home(),
                _ => return,
            }
        };
        self.obey(command);
        self.keep_up(&window);
        self.load_banners();
        self.render();
    }

    /// Busca o que falta antes de a seleção chegar ao fim, e esquece o que ficou para
    /// trás.
    fn keep_up(self: &Arc<Self>, window: &Window) {
        let (more, left) = {
            let state = self.state();
            let nav = &state.couch.nav;
            let columns = usize::try_from(Page::get(window).get_columns()).unwrap_or(1);
            let near = nav.offer + columns * 2 >= shop::cards(&state).len();
            let browsing = nav.screen == Screen::Store && nav.shelf_of_store == Shelf::Offers;
            let more = browsing && near && state.shop.has_more();
            let left = nav.screen != Screen::Offer && !state.shop.trail.is_empty();
            (more, left && window.get_page() != 6)
        };
        if more {
            self.more_offers();
        }
        if left {
            self.drop_offers();
        }
        let state = self.state();
        let nav = &state.couch.nav;
        let count = window.get_achievements().row_count();
        let more = nav.screen == Screen::Achievements && nav.row + 3 >= count;
        drop(state);
        if more && window.get_achievements_left() {
            window.invoke_more_achievements();
        }
    }

    fn obey(self: &Arc<Self>, command: Option<Command>) {
        let pick = |games: Vec<&GameEntry>, index: usize| {
            games.get(index).map(|game| game.app_name.clone())
        };
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match command {
            None => {}
            Some(Command::OpenShelf(index)) => {
                let id = pick(self.state().shelf(), index);
                if let Some(id) = id {
                    self.open(&id);
                }
            }
            Some(Command::OpenLibrary(index)) => {
                let id = pick(self.state().visible(), index);
                if let Some(id) = id {
                    self.open(&id);
                }
            }
            Some(Command::Press(button)) => {
                let buttons = match self.state().couch.nav.screen {
                    Screen::Offer => menu::offer_buttons(&window),
                    _ => menu::game_buttons(&window),
                };
                if let Some(button) = buttons.get(button) {
                    self.accept_entry(&window, button);
                }
            }
            Some(Command::EnterStore) => self.refresh_shop(),
            Some(Command::PickTab(tab)) => {
                let page = ShopPage::get(&window);
                if page.get_filtering() {
                    page.invoke_clear();
                }
                page.invoke_pick_tab(i32::try_from(tab).unwrap_or(0));
            }
            Some(Command::Filter(index)) => {
                if let Some(filter) = menu::filters(&window).get(index) {
                    self.accept_entry(&window, filter);
                }
            }
            Some(Command::OpenOffer(index)) => {
                let Some(card) = shop::cards(&self.state()).into_iter().nth(index) else {
                    return;
                };
                if card.id.is_empty() {
                    // Os grátis da semana só têm a página da Epic.
                    self.open_store(&card.page);
                } else {
                    self.other_offer(&card.id);
                }
            }
            Some(Command::CloseOffer) => {
                if !self.previous_offer() {
                    self.state().couch.nav.show_store();
                }
            }
            Some(Command::Photo(step)) => {
                let page = ShopPage::get(&window);
                let count = i32::try_from(page.get_photos().row_count()).unwrap_or(0);
                page.set_photo((page.get_photo() + step).rem_euclid(count.max(1)));
            }
            Some(Command::Row(index)) => {
                let rows = menu::rows(&self.state(), &window);
                if let Some(row) = rows.get(index) {
                    self.accept_entry(&window, row);
                }
            }
            Some(Command::Turn(index, step)) => {
                let rows = menu::rows(&self.state(), &window);
                let turned = rows
                    .get(index)
                    .is_some_and(|row| self.turn_entry(&window, row, step));
                if !turned && step < 0 {
                    self.state().couch.nav.leave_rows();
                }
            }
            Some(Command::Type(' ')) if self.searched().is_empty() => {}
            Some(Command::Type(key)) => {
                let mut text = self.searched();
                text.push(key);
                self.search_for(text);
            }
            Some(Command::Erase) => {
                let mut text = self.searched();
                text.pop();
                self.search_for(text);
            }
            Some(Command::ClearSearch) => self.state().query.clear(),
            Some(Command::Say) => {
                let page = FriendsPage::get(&window);
                self.say(&page.get_draft());
            }
            Some(Command::Scroll(step)) => {
                let page = Page::get(&window);
                page.invoke_scroll_chat(step);
                if step < 0 && page.get_chat_at_top() {
                    FriendsPage::get(&window).invoke_older();
                }
            }
            Some(Command::CloseChat) => {
                FriendsPage::get(&window).set_draft("".into());
                let mut state = self.state();
                state.friends.chat = None;
                state.couch.nav.show_friends();
            }
            Some(Command::Leave) => self.toggle_big_picture(),
        }
    }

    /// O texto da busca aberta, que é a da loja ou a da biblioteca.
    fn searched(&self) -> String {
        if self.writing() {
            let window = self.window.upgrade();
            return window.map_or_else(String::new, |window| {
                FriendsPage::get(&window).get_draft().into()
            });
        }
        let state = self.state();
        if state.couch.nav.in_store {
            state.shop.filter.text.clone()
        } else {
            state.query.clone()
        }
    }

    fn search_for(self: &Arc<Self>, text: String) {
        if self.writing() {
            if let Some(window) = self.window.upgrade() {
                FriendsPage::get(&window).set_draft(text.into());
            }
        } else if !self.state().couch.nav.in_store {
            self.state().query = text;
        } else if let Some(window) = self.window.upgrade() {
            let page = ShopPage::get(&window);
            page.set_text(text.as_str().into());
            page.invoke_search(text.into());
        }
    }

    /// Nas telas normais o controle faz as vezes do mouse.
    fn act_pointer(self: &Arc<Self>, window: &Window, action: Action) {
        let page = Page::get(window);
        let size = window
            .window()
            .size()
            .to_logical(window.window().scale_factor());
        let at = LogicalPosition::new(
            page.get_pointer_x().clamp(0.0, size.width - 1.0),
            page.get_pointer_y().clamp(0.0, size.height - 1.0),
        );
        let send = |event| {
            let _ = window.window().dispatch_event_with_result(event);
        };
        match action {
            Action::Point(x, y) => {
                let at = LogicalPosition::new(
                    (at.x + x * POINTER_SPEED).clamp(0.0, size.width - 1.0),
                    (at.y + y * POINTER_SPEED).clamp(0.0, size.height - 1.0),
                );
                page.set_pointer_x(at.x);
                page.set_pointer_y(at.y);
                page.invoke_show_pointer();
                send(WindowEvent::PointerMoved { position: at });
            }
            Action::Scroll(amount) => send(WindowEvent::PointerScrolled {
                position: at,
                delta_x: 0.0,
                delta_y: -amount * SCROLL_SPEED,
            }),
            Action::Accept(down) => {
                let button = PointerEventButton::Left;
                send(if down {
                    WindowEvent::PointerPressed {
                        position: at,
                        button,
                    }
                } else {
                    WindowEvent::PointerReleased {
                        position: at,
                        button,
                    }
                });
            }
            Action::Back => {
                // Da página de um jogo para a lista; da oferta para a loja.
                match window.get_page() {
                    1 => window.set_page(0),
                    6 => self.close_offer(),
                    _ => {}
                }
            }
            Action::Tab(step) => {
                let now = match window.get_page() {
                    1 => 0,
                    6 => 4,
                    page => page,
                };
                let count = i32::try_from(TABS.len()).unwrap_or(1);
                let index = TABS.iter().position(|tab| *tab == now).unwrap_or(0);
                let next = (i32::try_from(index).unwrap_or(0) + step).rem_euclid(count);
                window.set_page(TABS[usize::try_from(next).unwrap_or(0)]);
            }
            Action::Go(_) | Action::Search | Action::Filter | Action::Menu | Action::BigPicture => {
            }
        }
    }
}

pub(super) fn paint(state: &State, window: &Window) {
    let page = Page::get(window);
    let couch = &state.couch;
    page.set_open(couch.open);
    if !couch.open {
        return;
    }
    // Enquanto a imagem nova não chega, fica o fundo liso.
    let backdrop = state
        .highlighted()
        .and_then(|game| state.banners.get(&game.app_name));
    page.set_has_backdrop(backdrop.is_some());
    page.set_backdrop(backdrop.map(super::image).unwrap_or_default());
    let number = |value: usize| i32::try_from(value).unwrap_or(0);
    let shelf = state.shelf();
    let nav = &couch.nav;
    page.set_screen(match nav.screen {
        Screen::Home => 0,
        Screen::Library => 1,
        Screen::Search => 2,
        Screen::Game => 3,
        Screen::Store => 4,
        Screen::Offer => 5,
        Screen::Downloads => 6,
        Screen::Achievements => 7,
        Screen::Settings => 8,
        Screen::Friends => 9,
        Screen::Chat => 10,
    });
    page.set_in_store(nav.in_store);
    let account = state.origin.account.as_ref();
    let account = account.and_then(|id| state.accounts.iter().find(|(known, _)| known == id));
    let platform = state.origin.platform.map(super::Platform::name);
    let origin = account.map(|(_, name)| name.as_str()).or(platform);
    page.set_origin(origin.unwrap_or_default().into());
    page.set_store_shelf(match nav.shelf_of_store {
        Shelf::Tabs => 0,
        Shelf::Filters => 1,
        Shelf::Offers => 2,
    });
    page.set_filter(number(nav.filter));
    page.set_scroll(number(nav.scroll));
    page.set_section(number(nav.section));
    page.set_in_rows(nav.in_rows || nav.screen != Screen::Settings);
    page.set_row(number(nav.row));
    let names = menu::SECTIONS.map(|name| translate(name).into()).to_vec();
    sync(page.get_sections(), names, |model| {
        page.set_sections(model);
    });
    let entries = |entries: Vec<menu::Entry>| entries.iter().map(menu::Entry::row).collect();
    sync(
        page.get_rows(),
        entries(menu::rows(state, window)),
        |model| {
            page.set_rows(model);
        },
    );
    let buttons = match nav.screen {
        Screen::Offer => menu::offer_buttons(window),
        Screen::Game => menu::game_buttons(window),
        _ => Vec::new(),
    };
    sync(page.get_buttons(), entries(buttons), |model| {
        page.set_buttons(model);
    });
    let storing = nav.screen == Screen::Store || (nav.screen == Screen::Search && nav.in_store);
    let offers = if storing {
        shop::cards(state)
    } else {
        Vec::new()
    };
    page.set_offer(number(nav.offer.min(offers.len().saturating_sub(1))));
    sync(page.get_offers(), offers, |model| {
        page.set_offers(model);
    });
    let filters = if storing {
        menu::filters(window)
    } else {
        Vec::new()
    };
    sync(page.get_filters(), entries(filters), |model| {
        page.set_filters(model);
    });
    paint_dialog(state, &page);
    page.set_on_menu(nav.on_menu || shelf.is_empty());
    page.set_shelf_index(number(nav.shelf.min(shelf.len().saturating_sub(1))));
    page.set_menu_index(number(nav.menu));
    page.set_cell(number(
        nav.cell.min(state.visible().len().saturating_sub(1)),
    ));
    page.set_key(number(nav.key));
    page.set_button(number(nav.button));
    page.set_query(if nav.in_store {
        state.shop.filter.text.as_str().into()
    } else {
        state.query.as_str().into()
    });
    page.set_clock(super::Local::now().format("%H:%M").to_string().into());
    let account = state
        .accounts
        .iter()
        .find(|(id, _)| Some(id) == state.default_account.as_ref());
    page.set_account(account.map_or("", |(_, name)| name.as_str()).into());
    let items = shelf.into_iter().map(|game| game_item(state, game));
    sync(page.get_shelf(), items.collect(), |model| {
        page.set_shelf(model);
    });
    let keys = KEYS.chars().map(|key| match key {
        '<' => "⌫".into(),
        '_' => "␣".into(),
        key => key.to_uppercase().to_string().into(),
    });
    sync(page.get_keys(), keys.collect(), |model| {
        page.set_keys(model);
    });
}

/// Uma pergunta do programa vem antes das listas do Big Picture.
fn paint_dialog(state: &State, page: &Page) {
    let (title, options, choice) = match state.questions.front() {
        Some((question, _)) => (
            question.title.clone(),
            question.options.iter().map(Into::into).collect(),
            state.couch.choice,
        ),
        None => PICKER.with_borrow(|picker| {
            picker
                .as_ref()
                .map(|picker| (picker.title.clone(), picker.options.clone(), picker.index))
                .unwrap_or_default()
        }),
    };
    page.set_prompt(title.into());
    page.set_choice(i32::try_from(choice).unwrap_or(0));
    sync(page.get_options(), options, |model| {
        page.set_options(model);
    });
}
