//! Navegação do Big Picture: só onde a seleção está. Não conhece a janela nem os
//! jogos, apenas quantos há.

use crate::gamepad::Way;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Home,
    Library,
    Search,
    Game,
    Achievements,
    Store,
    Offer,
    Downloads,
    Settings,
    Friends,
    Chat,
}

/// As três partes da loja, de cima para baixo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shelf {
    #[default]
    Tabs,
    Filters,
    Offers,
}

/// Itens do início, na ordem da tela.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Library,
    Store,
    Friends,
    Downloads,
    Settings,
    Leave,
}

pub const MENU: [Item; 6] = [
    Item::Library,
    Item::Store,
    Item::Friends,
    Item::Downloads,
    Item::Settings,
    Item::Leave,
];

/// Teclado da busca, dez por linha. `<` apaga e `_` é espaço.
pub const KEYS: &str = "1234567890qwertyuiopasdfghjkl<zxcvbnm_-'";
const KEYS_PER_ROW: usize = 10;

#[derive(Debug, Clone, Copy, Default)]
pub struct Sizes {
    /// Jogos em "Continuar jogando".
    pub shelf: usize,
    pub library: usize,
    pub columns: usize,
    /// Botões da página do jogo ou da oferta.
    pub buttons: usize,
    pub tabs: usize,
    pub filters: usize,
    pub offers: usize,
    /// Partes dos ajustes e linhas da lista na tela.
    pub sections: usize,
    pub rows: usize,
    /// Quantos passos a página da oferta rola.
    pub scroll: usize,
}

/// O que a janela precisa fazer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Abrir o jogo nesta posição da prateleira ou da biblioteca.
    OpenShelf(usize),
    OpenLibrary(usize),
    /// Botão da página do jogo ou da oferta.
    Press(usize),
    EnterStore,
    PickTab(usize),
    Filter(usize),
    OpenOffer(usize),
    CloseOffer,
    /// Foto anterior (-1) ou próxima (1) da oferta.
    Photo(i32),
    /// Confirmar uma linha, ou mudar o valor dela para um lado.
    Row(usize),
    Turn(usize, i32),
    Type(char),
    Erase,
    ClearSearch,
    /// Enviar o que foi escrito na conversa.
    Say,
    /// Mensagens mais antigas (-1) ou mais novas (1).
    Scroll(i32),
    CloseChat,
    Leave,
}

#[derive(Debug, Clone, Default)]
pub struct Big {
    pub screen: Screen,
    /// No início: falso na prateleira, verdadeiro no menu.
    pub on_menu: bool,
    pub shelf: usize,
    pub menu: usize,
    pub cell: usize,
    pub key: usize,
    pub button: usize,
    pub shelf_of_store: Shelf,
    pub tab: usize,
    pub filter: usize,
    pub offer: usize,
    pub scroll: usize,
    pub section: usize,
    /// Nos ajustes: falso na lista de partes.
    pub in_rows: bool,
    pub row: usize,
    /// A busca aberta é a da loja.
    pub in_store: bool,
    /// Para onde voltar da página do jogo.
    origin: Screen,
    searching: bool,
}

/// Anda numa linha, sem dar a volta.
fn along(at: usize, way: Way, count: usize) -> usize {
    match way {
        Way::Left => at.saturating_sub(1),
        Way::Right => (at + 1).min(count.saturating_sub(1)),
        Way::Up | Way::Down => at,
    }
}

/// Anda numa lista, sem dar a volta.
fn down(at: usize, way: Way, count: usize) -> usize {
    match way {
        Way::Up => at.saturating_sub(1),
        Way::Down => (at + 1).min(count.saturating_sub(1)),
        Way::Left | Way::Right => at,
    }
}

/// Anda numa grade. Na última linha incompleta, desce para o último item.
fn across(at: usize, way: Way, count: usize, columns: usize) -> usize {
    let (columns, last) = (columns.max(1), count.saturating_sub(1));
    match way {
        Way::Left if !at.is_multiple_of(columns) => at - 1,
        Way::Right if at % columns + 1 < columns => (at + 1).min(last),
        Way::Up if at >= columns => at - columns,
        Way::Down if at / columns < last / columns => (at + columns).min(last),
        _ => at,
    }
}

impl Big {
    /// A lista pode ter encolhido desde a última vez.
    pub fn fit(&mut self, sizes: Sizes) {
        self.shelf = self.shelf.min(sizes.shelf.saturating_sub(1));
        self.cell = self.cell.min(sizes.library.saturating_sub(1));
        self.on_menu |= sizes.shelf == 0;
        self.button = self.button.min(sizes.buttons.saturating_sub(1));
        self.filter = self.filter.min(sizes.filters.saturating_sub(1));
        self.offer = self.offer.min(sizes.offers.saturating_sub(1));
        self.row = self.row.min(sizes.rows.saturating_sub(1));
        self.scroll = self.scroll.min(sizes.scroll);
        if sizes.offers == 0 && self.shelf_of_store == Shelf::Offers {
            self.shelf_of_store = Shelf::Filters;
        }
    }

    pub fn go(&mut self, way: Way, sizes: Sizes) -> Option<Command> {
        self.fit(sizes);
        match self.screen {
            Screen::Home => match way {
                Way::Up => self.on_menu = sizes.shelf == 0,
                Way::Down => self.on_menu = true,
                _ if self.on_menu => self.menu = along(self.menu, way, MENU.len()),
                _ => self.shelf = along(self.shelf, way, sizes.shelf),
            },
            Screen::Library => {
                let top = self.cell < sizes.columns.max(1);
                if self.searching && top && way == Way::Up {
                    self.screen = Screen::Search;
                } else {
                    self.cell = across(self.cell, way, sizes.library, sizes.columns);
                }
            }
            Screen::Search => {
                let bottom = self.key / KEYS_PER_ROW == (KEYS.len() - 1) / KEYS_PER_ROW;
                if bottom && way == Way::Down {
                    self.show_results(sizes);
                } else {
                    self.key = across(self.key, way, KEYS.len(), KEYS_PER_ROW);
                }
            }
            Screen::Chat => self.key = across(self.key, way, KEYS.len(), KEYS_PER_ROW),
            Screen::Game => self.button = along(self.button, way, sizes.buttons),
            Screen::Store => return self.go_store(way, sizes),
            Screen::Offer => match way {
                Way::Up => self.scroll = self.scroll.saturating_sub(1),
                Way::Down => self.scroll = (self.scroll + 1).min(sizes.scroll),
                _ => self.button = along(self.button, way, sizes.buttons),
            },
            Screen::Achievements | Screen::Downloads | Screen::Friends => {
                self.row = down(self.row, way, sizes.rows);
            }
            Screen::Settings if self.in_rows => match way {
                Way::Left => return Some(Command::Turn(self.row, -1)),
                Way::Right => return Some(Command::Turn(self.row, 1)),
                _ => self.row = down(self.row, way, sizes.rows),
            },
            Screen::Settings if way == Way::Right => self.enter_rows(),
            Screen::Settings => {
                self.section = down(self.section, way, sizes.sections);
                self.row = 0;
            }
        }
        None
    }

    fn go_store(&mut self, way: Way, sizes: Sizes) -> Option<Command> {
        match (self.shelf_of_store, way) {
            (Shelf::Tabs, Way::Down) => self.shelf_of_store = Shelf::Filters,
            (Shelf::Tabs, _) => {
                let tab = along(self.tab, way, sizes.tabs);
                if tab != self.tab {
                    return self.pick_tab(tab);
                }
            }
            (Shelf::Filters, Way::Up) => self.shelf_of_store = Shelf::Tabs,
            (Shelf::Filters, Way::Down) if sizes.offers > 0 => {
                self.shelf_of_store = Shelf::Offers;
            }
            (Shelf::Filters, _) => self.filter = along(self.filter, way, sizes.filters),
            (Shelf::Offers, Way::Up) if self.offer < sizes.columns.max(1) => {
                self.shelf_of_store = Shelf::Filters;
            }
            (Shelf::Offers, _) => {
                self.offer = across(self.offer, way, sizes.offers, sizes.columns);
            }
        }
        None
    }

    fn pick_tab(&mut self, tab: usize) -> Option<Command> {
        self.tab = tab;
        self.offer = 0;
        Some(Command::PickTab(tab))
    }

    /// LB e RB: abas da loja, fotos da oferta ou partes dos ajustes.
    pub fn step(&mut self, step: i32, sizes: Sizes) -> Option<Command> {
        let way = if step < 0 { Way::Left } else { Way::Right };
        match self.screen {
            Screen::Store => {
                let tab = along(self.tab, way, sizes.tabs);
                (tab != self.tab).then(|| self.pick_tab(tab)).flatten()
            }
            Screen::Offer => Some(Command::Photo(step)),
            Screen::Chat => Some(Command::Scroll(step)),
            Screen::Settings => {
                self.section = along(self.section, way, sizes.sections);
                self.row = 0;
                None
            }
            _ => None,
        }
    }

    fn enter_rows(&mut self) {
        self.in_rows = true;
        self.row = 0;
    }

    /// Esquerda numa linha sem valor volta para a lista de partes.
    pub fn leave_rows(&mut self) {
        self.in_rows = false;
    }

    pub fn show_offer(&mut self) {
        self.screen = Screen::Offer;
        self.button = 0;
        self.scroll = 0;
    }

    pub fn show_chat(&mut self) {
        self.screen = Screen::Chat;
        self.key = 0;
    }

    /// Volta para a lista, na mesma pessoa.
    pub fn show_friends(&mut self) {
        self.screen = Screen::Friends;
    }

    pub fn show_store(&mut self) {
        self.screen = Screen::Store;
    }

    pub fn show_achievements(&mut self) {
        self.screen = Screen::Achievements;
        self.row = 0;
    }

    /// Mostra um jogo da biblioteca a partir da loja; voltar retorna a ela.
    pub fn show_game(&mut self) {
        self.open();
        self.origin = Screen::Store;
    }

    fn show_results(&mut self, sizes: Sizes) {
        if self.in_store {
            if sizes.offers > 0 {
                self.screen = Screen::Store;
                self.shelf_of_store = Shelf::Offers;
                self.offer = 0;
            }
        } else if sizes.library > 0 {
            self.screen = Screen::Library;
            self.cell = 0;
        }
    }

    pub fn accept(&mut self, sizes: Sizes) -> Option<Command> {
        self.fit(sizes);
        match self.screen {
            Screen::Home if self.on_menu => match MENU[self.menu] {
                Item::Library => {
                    self.screen = Screen::Library;
                    None
                }
                Item::Store => {
                    self.screen = Screen::Store;
                    Some(Command::EnterStore)
                }
                Item::Friends => {
                    self.screen = Screen::Friends;
                    self.row = 0;
                    None
                }
                Item::Downloads => {
                    self.screen = Screen::Downloads;
                    self.row = 0;
                    None
                }
                Item::Settings => {
                    self.screen = Screen::Settings;
                    self.in_rows = false;
                    self.row = 0;
                    None
                }
                Item::Leave => Some(Command::Leave),
            },
            Screen::Home => {
                self.open();
                Some(Command::OpenShelf(self.shelf))
            }
            Screen::Library if sizes.library == 0 => None,
            Screen::Library => {
                self.open();
                Some(Command::OpenLibrary(self.cell))
            }
            Screen::Search | Screen::Chat => match KEYS.chars().nth(self.key)? {
                '<' => Some(Command::Erase),
                '_' => Some(Command::Type(' ')),
                key => Some(Command::Type(key)),
            },
            Screen::Game | Screen::Offer => Some(Command::Press(self.button)),
            Screen::Store => match self.shelf_of_store {
                Shelf::Tabs => Some(Command::PickTab(self.tab)),
                Shelf::Filters => Some(Command::Filter(self.filter)),
                Shelf::Offers => Some(Command::OpenOffer(self.offer)),
            },
            Screen::Settings if !self.in_rows => {
                self.enter_rows();
                None
            }
            Screen::Achievements => None,
            _ if sizes.rows == 0 => None,
            Screen::Settings | Screen::Downloads | Screen::Friends => Some(Command::Row(self.row)),
        }
    }

    fn open(&mut self) {
        self.origin = self.screen;
        self.screen = Screen::Game;
        self.button = 0;
    }

    pub fn back(&mut self) -> Option<Command> {
        match self.screen {
            // Sair do Big Picture é de propósito, pelo menu.
            Screen::Home => {
                self.on_menu = true;
                self.menu = MENU.len() - 1;
                None
            }
            Screen::Game => {
                self.screen = self.origin;
                None
            }
            Screen::Achievements => {
                self.screen = Screen::Game;
                None
            }
            Screen::Offer => Some(Command::CloseOffer),
            Screen::Chat => Some(Command::CloseChat),
            Screen::Settings if self.in_rows => {
                self.in_rows = false;
                None
            }
            Screen::Store | Screen::Downloads | Screen::Settings | Screen::Friends => {
                self.screen = Screen::Home;
                None
            }
            Screen::Search if self.in_store => {
                self.screen = Screen::Store;
                None
            }
            Screen::Library if self.searching => {
                self.screen = Screen::Search;
                None
            }
            Screen::Library => {
                self.screen = Screen::Home;
                None
            }
            Screen::Search => {
                self.searching = false;
                self.screen = Screen::Home;
                self.cell = 0;
                Some(Command::ClearSearch)
            }
        }
    }

    /// Na loja a busca é a dela; no resto, a da biblioteca. Numa conversa, o mesmo botão
    /// envia.
    pub fn search(&mut self) -> Option<Command> {
        if self.screen == Screen::Chat {
            return Some(Command::Say);
        }
        self.in_store = match self.screen {
            Screen::Store | Screen::Offer => true,
            Screen::Search => self.in_store,
            _ => false,
        };
        self.searching |= !self.in_store;
        self.screen = Screen::Search;
        None
    }

    pub fn home(&mut self) -> Option<Command> {
        let clear = self.searching.then_some(Command::ClearSearch);
        *self = Self {
            shelf: self.shelf,
            tab: self.tab,
            ..Self::default()
        };
        clear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: Sizes = Sizes {
        shelf: 3,
        library: 8,
        columns: 5,
        buttons: 3,
        tabs: 4,
        filters: 6,
        offers: 12,
        sections: 4,
        rows: 3,
        scroll: 5,
    };

    fn at(screen: Screen) -> Big {
        Big {
            screen,
            ..Big::default()
        }
    }

    #[test]
    fn a_chat_is_written_with_the_same_keys_and_goes_back_to_the_person() {
        let mut big = at(Screen::Friends);
        big.go(Way::Down, SIZES);
        assert_eq!(big.accept(SIZES), Some(Command::Row(1)));
        big.show_chat();
        assert_eq!(big.accept(SIZES), Some(Command::Type('1')));
        assert_eq!(big.search(), Some(Command::Say));
        assert_eq!(big.step(-1, SIZES), Some(Command::Scroll(-1)));
        assert_eq!(big.back(), Some(Command::CloseChat));
        big.show_friends();
        assert_eq!((big.screen, big.row), (Screen::Friends, 1));
    }

    #[test]
    fn the_store_goes_from_tabs_to_filters_to_offers() {
        let mut big = at(Screen::Store);
        assert_eq!(big.go(Way::Left, SIZES), None, "já está na primeira aba");
        assert_eq!(big.go(Way::Right, SIZES), Some(Command::PickTab(1)));
        assert_eq!(big.step(1, SIZES), Some(Command::PickTab(2)));
        big.go(Way::Down, SIZES);
        assert_eq!(big.accept(SIZES), Some(Command::Filter(0)));
        big.go(Way::Down, SIZES);
        big.go(Way::Down, SIZES);
        assert_eq!(big.accept(SIZES), Some(Command::OpenOffer(5)));
        big.show_offer();
        assert_eq!(big.step(-1, SIZES), Some(Command::Photo(-1)));
        assert_eq!(big.back(), Some(Command::CloseOffer));
        big.show_store();
        // Uma busca sem resultado não deixa a seleção num cartão que sumiu.
        let empty = Sizes { offers: 0, ..SIZES };
        assert_eq!(big.accept(empty), Some(Command::Filter(0)));
        big.back();
        assert_eq!(big.screen, Screen::Home);
    }

    #[test]
    fn the_store_has_its_own_search() {
        let mut big = at(Screen::Store);
        big.search();
        assert!(big.in_store);
        for _ in 0..4 {
            big.go(Way::Down, SIZES);
        }
        assert_eq!(big.screen, Screen::Store);
        assert_eq!(big.accept(SIZES), Some(Command::OpenOffer(0)));
        big.search();
        assert_eq!(big.back(), None, "o texto da busca fica como filtro");
        assert_eq!(big.screen, Screen::Store);
        let mut big = at(Screen::Library);
        big.search();
        assert!(!big.in_store);
    }

    #[test]
    fn settings_have_parts_and_rows() {
        let mut big = at(Screen::Settings);
        big.go(Way::Down, SIZES);
        assert_eq!(big.section, 1);
        assert_eq!(big.accept(SIZES), None);
        big.go(Way::Down, SIZES);
        assert_eq!(big.accept(SIZES), Some(Command::Row(1)));
        assert_eq!(big.go(Way::Right, SIZES), Some(Command::Turn(1, 1)));
        big.back();
        assert_eq!((big.screen, big.in_rows), (Screen::Settings, false));
        big.back();
        assert_eq!(big.screen, Screen::Home);
    }

    #[test]
    fn the_home_row_and_menu_do_not_wrap() {
        let mut big = Big::default();
        for _ in 0..9 {
            big.go(Way::Right, SIZES);
        }
        assert_eq!(big.shelf, 2);
        big.go(Way::Down, SIZES);
        assert!(big.on_menu);
        assert_eq!(big.accept(SIZES), None);
        assert_eq!(big.screen, Screen::Library);
        assert_eq!(big.back(), None);
        big.go(Way::Up, SIZES);
        assert_eq!((big.on_menu, big.shelf), (false, 2), "lembra onde estava");
    }

    #[test]
    fn the_grid_reaches_a_short_last_row() {
        let mut big = Big {
            screen: Screen::Library,
            cell: 4,
            ..Big::default()
        };
        big.go(Way::Right, SIZES);
        assert_eq!(big.cell, 4, "não pula para a linha de baixo");
        big.go(Way::Down, SIZES);
        assert_eq!(big.cell, 7);
        big.go(Way::Down, SIZES);
        assert_eq!(big.cell, 7);
        big.go(Way::Up, SIZES);
        assert_eq!(big.cell, 2);
    }

    #[test]
    fn a_game_returns_to_where_it_was_opened() {
        let mut big = Big {
            screen: Screen::Library,
            cell: 6,
            ..Big::default()
        };
        assert_eq!(big.accept(SIZES), Some(Command::OpenLibrary(6)));
        assert_eq!(big.accept(SIZES), Some(Command::Press(0)));
        big.back();
        assert_eq!((big.screen, big.cell), (Screen::Library, 6));
    }

    #[test]
    fn search_types_shows_results_and_clears() {
        let mut big = Big::default();
        big.search();
        assert_eq!(big.accept(SIZES), Some(Command::Type('1')));
        let empty = Sizes {
            library: 0,
            ..SIZES
        };
        for _ in 0..6 {
            big.go(Way::Down, empty);
        }
        assert_eq!(big.screen, Screen::Search, "sem resultados não há onde ir");
        big.go(Way::Down, SIZES);
        assert_eq!(big.screen, Screen::Library);
        big.back();
        assert_eq!(big.screen, Screen::Search);
        assert_eq!(big.back(), Some(Command::ClearSearch));
    }

    #[test]
    fn nothing_breaks_without_games() {
        let mut big = Big::default();
        let none = Sizes::default();
        for way in [Way::Up, Way::Right, Way::Down, Way::Left] {
            big.go(way, none);
        }
        assert!(big.on_menu);
        big.screen = Screen::Library;
        big.go(Way::Down, none);
        assert_eq!(big.accept(none), None);
        assert_eq!(KEYS.len(), 40);
    }
}
