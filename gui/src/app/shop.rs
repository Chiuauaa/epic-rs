//! A aba Loja: vitrine, busca e a página de cada jogo.

use epic_rs::api::shop::{self, Collection, Details, Filter, GENRES, Offer, Order, Spoken};

use super::{
    App, Arc, Duration, HashMap, HashSet, Instant, Pixels, STORE_IMAGE, State, Utc, Window,
    friendly, http_client, image, store_item, sync,
};
use crate::ui::{OfferDetail, Photo, Requirement, Shop as Page, StoreItem};
use chrono::{DateTime, Datelike, Local};
use epic_rs::i18n::{self, tr, translate};
use epic_rs::library::is_epic;
use slint::{ComponentHandle, Global};

const PHOTO: (u32, u32) = (1280, 720);
/// Opções de preço máximo, em reais; a primeira é sem limite.
const PRICES: [Option<u32>; 5] = [None, Some(20), Some(50), Some(100), Some(200)];
const ORDERS: [Order; 4] = [
    Order::Relevance,
    Order::Newest,
    Order::Cheapest,
    Order::Title,
];
/// Por quanto tempo uma coleção vale sem perguntar de novo.
const FRESH: Duration = Duration::from_hours(1);
/// Quantas ofertas das coleções aparecem por vez.
const STEP: usize = 24;

#[derive(Default)]
pub struct Shop {
    /// Posição em [`Collection::ALL`]; a primeira aba também mostra os grátis.
    tab: usize,
    shelves: HashMap<Collection, Vec<Offer>>,
    /// Quando cada coleção chegou.
    fetched: HashMap<Collection, Instant>,
    shown: usize,
    pub(super) filter: Filter,
    found: Vec<Offer>,
    total: usize,
    loading: bool,
    error: Option<String>,
    /// Muda a cada pedido; a resposta de um pedido antigo é descartada.
    request: u64,
    /// O jogo aberto e os que levaram a ele.
    pub(super) trail: Vec<Offer>,
    details: Option<Details>,
    details_error: Option<String>,
    photos: HashMap<String, Pixels>,
}

impl Shop {
    fn is_fresh(&self, collection: Collection) -> bool {
        let fetched = self.fetched.get(&collection);
        fetched.is_some_and(|time| time.elapsed() < FRESH)
    }

    fn collection(&self) -> Collection {
        Collection::ALL[self.tab.saturating_sub(1)]
    }

    /// As ofertas da lista na tela.
    fn offers(&self) -> &[Offer] {
        if !self.filter.is_empty() {
            return &self.found;
        }
        let shelf = self.shelves.get(&self.collection());
        let shelf = shelf.map_or(&[][..], Vec::as_slice);
        &shelf[..shelf.len().min(self.shown)]
    }

    pub(super) fn has_more(&self) -> bool {
        if self.filter.is_empty() {
            let shelf = self.shelves.get(&self.collection());
            return shelf.is_some_and(|shelf| shelf.len() > self.shown);
        }
        self.found.len() < self.total
    }

    pub(super) fn others(&self) -> &[Offer] {
        self.details.as_ref().map_or(&[], |details| &details.others)
    }

    /// Imagens que a tela pode mostrar agora.
    pub fn images(&self) -> impl Iterator<Item = &String> {
        let offers = self.offers().iter().chain(self.others());
        offers.filter_map(|offer| offer.image.as_ref())
    }

    /// Fotos do jogo aberto; sem nenhuma, vale a imagem da oferta.
    fn gallery(&self) -> Vec<String> {
        match &self.details {
            Some(details) if !details.images.is_empty() => details.images.clone(),
            Some(details) => details.offer.image.iter().cloned().collect(),
            None => Vec::new(),
        }
    }
}

impl App {
    pub(super) fn connect_shop(self: &Arc<Self>, window: &Window) {
        let page = Page::get(window);
        macro_rules! on {
            ($event:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = Arc::clone(self);
                page.$event(move |$($arg),*| { $body; });
            }};
        }
        on!(on_visit, |app, page| app.open_store(&page));
        on!(on_pick_account, |app, index| app.pick_store_account(index));
        on!(on_shown, |app| app.refresh_shop());
        on!(on_pick_tab, |app, index| {
            app.state().shop.tab = usize::try_from(index).unwrap_or(0);
            app.restart_shop(Duration::ZERO);
        });
        on!(on_search, |app, text| {
            app.state().shop.filter.text = text.into();
            // Espera a pessoa terminar de escrever.
            app.restart_shop(Duration::from_millis(350));
        });
        on!(on_pick_genre, |app, index| app.filter_shop(|filter| {
            let index = usize::try_from(index - 1).ok();
            filter.genre = index.and_then(|i| GENRES.get(i)).map(|genre| genre.1);
        }));
        on!(on_pick_price, |app, index| app.filter_shop(|filter| {
            let index = usize::try_from(index).unwrap_or(0);
            filter.max_price = PRICES.get(index).copied().flatten();
        }));
        on!(on_pick_order, |app, index| app.filter_shop(|filter| {
            let index = usize::try_from(index).unwrap_or(0);
            filter.order = ORDERS.get(index).copied().unwrap_or_default();
        }));
        on!(on_set_on_sale, |app, on| app
            .filter_shop(|filter| filter.on_sale = on));
        on!(on_clear, |app| {
            if let Some(window) = app.window.upgrade() {
                window.global::<Page>().set_text("".into());
            }
            app.filter_shop(|filter| *filter = Filter::default());
        });
        on!(on_more, |app| app.more_offers());
        on!(on_open, |app, id| app.open_offer(&id));
        on!(on_back, |app| app.close_offer());
    }

    /// Os textos da loja vêm da Epic no idioma do programa.
    pub(super) fn forget_shop(self: &Arc<Self>) {
        {
            let mut state = self.state();
            state.shop.shelves.clear();
            state.shop.fetched.clear();
            state.shop.details = None;
        }
        self.restart_shop(Duration::ZERO);
    }

    fn filter_shop(self: &Arc<Self>, change: impl FnOnce(&mut Filter)) {
        change(&mut self.state().shop.filter);
        self.restart_shop(Duration::ZERO);
    }

    /// Busca o que faltar ao entrar na aba.
    pub(super) fn refresh_shop(self: &Arc<Self>) {
        let missing = {
            let mut state = self.state();
            let shop = &mut state.shop;
            shop.shown = shop.shown.max(STEP);
            let old = shop.filter.is_empty() && !shop.is_fresh(shop.collection());
            (old || shop.offers().is_empty()) && !shop.loading
        };
        if missing {
            self.load_offers(Duration::ZERO);
        } else {
            self.load_shop_images();
        }
    }

    /// Começa a lista de novo, do topo, depois de `delay`.
    fn restart_shop(self: &Arc<Self>, delay: Duration) {
        {
            let mut state = self.state();
            state.shop.shown = STEP;
            state.shop.found.clear();
            state.shop.total = 0;
        }
        if let Some(window) = self.window.upgrade() {
            window.global::<Page>().set_offset(0.0);
        }
        self.load_offers(delay);
    }

    pub(super) fn more_offers(self: &Arc<Self>) {
        {
            let mut state = self.state();
            if state.shop.loading {
                return;
            }
            if state.shop.filter.is_empty() && state.shop.error.is_none() {
                state.shop.shown += STEP;
            }
        }
        self.load_offers(Duration::ZERO);
    }

    fn load_offers(self: &Arc<Self>, delay: Duration) {
        let (request, filter, start, collection, ready) = {
            let mut state = self.state();
            let shop = &mut state.shop;
            shop.request += 1;
            shop.error = None;
            let collection = shop.collection();
            let ready = shop.filter.is_empty() && shop.is_fresh(collection);
            shop.loading = !ready;
            let filter = shop.filter.clone();
            (shop.request, filter, shop.found.len(), collection, ready)
        };
        self.render();
        if ready {
            self.load_shop_images();
            return;
        }
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            if app.state().shop.request != request {
                return;
            }
            let searching = !filter.is_empty();
            let result = async {
                let (http, base) = (http_client()?, shop::BASE_URL);
                if searching {
                    shop::search(&http, base, &filter, start, Utc::now()).await
                } else {
                    let list = shop::collection(&http, base, collection).await?;
                    Ok((list, 0))
                }
            };
            let result = result.await;
            {
                let mut state = app.state();
                let shop = &mut state.shop;
                if shop.request != request {
                    return;
                }
                shop.loading = false;
                match result {
                    Ok((list, total)) if searching => {
                        // A lista pode andar entre um pedido e outro.
                        let known: HashSet<String> =
                            shop.found.iter().map(|offer| offer.id.clone()).collect();
                        let empty = list.is_empty();
                        let new = list.into_iter().filter(|offer| !known.contains(&offer.id));
                        shop.found.extend(new);
                        shop.total = if empty { shop.found.len() } else { total };
                    }
                    Ok((list, _)) => {
                        shop.shelves.insert(collection, list);
                        shop.fetched.insert(collection, Instant::now());
                    }
                    Err(error) => shop.error = Some(friendly(&format!("{error:#}"))),
                }
            }
            app.render();
            app.load_shop_images();
        });
    }

    pub(super) fn open_offer(self: &Arc<Self>, id: &str) {
        let offer = {
            let mut state = self.state();
            let shop = &mut state.shop;
            let mut offers = shop.offers().iter().chain(shop.others());
            let Some(offer) = offers.find(|offer| offer.id == id).cloned() else {
                return;
            };
            shop.trail.push(offer.clone());
            offer
        };
        self.show_offer(offer);
    }

    pub(super) fn close_offer(self: &Arc<Self>) {
        if self.previous_offer() {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.set_page(4);
        }
        self.render();
    }

    /// Volta à oferta que levou a esta. Falso se não havia, e então nenhuma fica aberta.
    pub(super) fn previous_offer(self: &Arc<Self>) -> bool {
        let previous = {
            let mut state = self.state();
            state.shop.trail.pop();
            state.shop.trail.last().cloned()
        };
        if let Some(offer) = previous {
            self.show_offer(offer);
            return true;
        }
        self.drop_offers();
        false
    }

    pub(super) fn drop_offers(&self) {
        let mut state = self.state();
        state.shop.trail.clear();
        state.shop.details = None;
        state.shop.photos.clear();
    }

    fn show_offer(self: &Arc<Self>, offer: Offer) {
        {
            let mut state = self.state();
            state.shop.details = None;
            state.shop.details_error = None;
            state.shop.photos.clear();
        }
        if let Some(window) = self.window.upgrade() {
            window.global::<Page>().set_photo(0);
        }
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let found = async {
                let http = http_client()?;
                shop::details(&http, shop::BASE_URL, &offer.namespace, &offer.id).await
            };
            let found = found.await;
            let photos = {
                let mut state = app.state();
                let shop = &mut state.shop;
                if shop.trail.last().map(|open| &open.id) != Some(&offer.id) {
                    return;
                }
                match found {
                    Ok(details) => shop.details = Some(details),
                    Err(error) => shop.details_error = Some(friendly(&format!("{error:#}"))),
                }
                shop.gallery()
            };
            app.render();
            app.load_shop_images();
            for url in photos {
                let (app, id) = (Arc::clone(&app), offer.id.clone());
                tokio::spawn(async move {
                    let pixels = app.covers.load(&url, PHOTO.0, PHOTO.1).await;
                    let mut state = app.state();
                    let open = state.shop.trail.last().map(|open| &open.id);
                    if let Ok(pixels) = pixels
                        && open == Some(&id)
                    {
                        state.shop.photos.insert(url, pixels);
                        drop(state);
                        app.render();
                    }
                });
            }
        });
    }

    /// Carrega as imagens das listas na tela e solta as que saíram dela.
    pub(super) fn load_shop_images(self: &Arc<Self>) {
        let missing: Vec<String> = {
            let mut state = self.state();
            let state = &mut *state;
            let free = state.free.iter().filter_map(|game| game.image.as_ref());
            let wanted: Vec<String> = free.chain(state.shop.images()).cloned().collect();
            let keep: HashSet<&String> = wanted.iter().collect();
            state.store_images.retain(|url, _| keep.contains(url));
            let mut seen = HashSet::new();
            wanted
                .iter()
                .filter(|url| !state.store_images.contains_key(*url) && seen.insert(*url))
                .cloned()
                .collect()
        };
        for url in missing {
            let app = Arc::clone(self);
            self.runtime.spawn(async move {
                let pixels = app.covers.load(&url, STORE_IMAGE.0, STORE_IMAGE.1).await;
                if let Ok(pixels) = pixels {
                    app.state().store_images.insert(url, pixels);
                    app.render();
                }
            });
        }
    }
}

/// Tudo o que a aba mostra, numa lista só: no Big Picture os grátis vêm antes.
pub(super) fn cards(state: &State) -> Vec<StoreItem> {
    let (shop, now) = (&state.shop, Utc::now());
    let first = shop.tab == 0 && shop.filter.is_empty();
    let free = |open: bool| {
        let games = state.free.iter();
        games.filter(move |game| first && game.end > now && game.is_open(now) == open)
    };
    free(true)
        .chain(free(false))
        .map(|game| store_item(state, game, now))
        .chain(shop.offers().iter().map(|offer| card(state, offer, now)))
        .collect()
}

/// Passa a loja para a janela.
pub(super) fn paint(state: &State, window: &Window) {
    let page = window.global::<Page>();
    let shop = &state.shop;
    let now = Utc::now();
    let free = |open: bool| -> Vec<StoreItem> {
        let games = state.free.iter();
        let games = games.filter(|game| game.end > now && game.is_open(now) == open);
        games.map(|game| store_item(state, game, now)).collect()
    };
    sync(page.get_free_now(), free(true), |model| {
        page.set_free_now(model)
    });
    sync(page.get_free_soon(), free(false), |model| {
        page.set_free_soon(model)
    });
    page.set_free_error(state.store_error.as_deref().unwrap_or_default().into());
    page.set_busy(state.store_open);
    let epic = state.accounts.iter().filter(|(id, _)| is_epic(id));
    let names = epic.map(|(_, name)| name.into());
    sync(page.get_accounts(), names.collect(), |model| {
        page.set_accounts(model)
    });
    let account = state.store_account().unwrap_or(0);
    page.set_account_index(i32::try_from(account).unwrap_or(0));

    let names =
        std::iter::once(translate("Destaques")).chain(Collection::ALL.map(Collection::name));
    let names = names.map(Into::into).collect();
    sync(page.get_tabs(), names, |model| page.set_tabs(model));
    let names = std::iter::once(translate("Todos os gêneros"))
        .chain(GENRES.map(|genre| translate(genre.0)));
    let names = names.map(Into::into).collect();
    sync(page.get_genres(), names, |model| page.set_genres(model));

    let filtering = !shop.filter.is_empty();
    let index = |found: Option<usize>| found.and_then(|i| i32::try_from(i).ok()).unwrap_or(0);
    page.set_filtering(filtering);
    page.set_tab(if filtering { -1 } else { index(Some(shop.tab)) });
    let genre = GENRES
        .iter()
        .position(|genre| Some(genre.1) == shop.filter.genre);
    page.set_genre_index(genre.map_or(0, |i| index(Some(i + 1))));
    page.set_price_index(index(
        PRICES.iter().position(|max| *max == shop.filter.max_price),
    ));
    page.set_order_index(index(
        ORDERS.iter().position(|order| *order == shop.filter.order),
    ));
    page.set_on_sale(shop.filter.on_sale);
    page.set_language(i18n::current().name().into());
    page.set_title(
        match (filtering, shop.loading, shop.total) {
            (false, ..) => shop.collection().name().to_owned(),
            (true, true, 0) => translate("Resultado da busca").to_owned(),
            (true, _, 0) => translate("Nenhum jogo encontrado").to_owned(),
            (true, _, 1) => translate("1 jogo encontrado").to_owned(),
            (true, _, total) => tr!("{total} jogos encontrados"),
        }
        .into(),
    );
    page.set_loading(shop.loading);
    page.set_error(shop.error.as_deref().unwrap_or_default().into());
    page.set_has_more(shop.has_more());
    let cards = |offers: &[Offer]| offers.iter().map(|offer| card(state, offer, now)).collect();
    sync(page.get_items(), cards(shop.offers()), |model| {
        page.set_items(model)
    });
    sync(page.get_others(), cards(shop.others()), |model| {
        page.set_others(model)
    });

    let Some(offer) = shop.trail.last() else {
        return;
    };
    page.set_offer(detail(state, offer, now));
    let photos = shop.gallery().into_iter().map(|url| {
        let photo = shop.photos.get(&url).map(image);
        Photo {
            has_image: photo.is_some(),
            image: photo.unwrap_or_default(),
        }
    });
    sync(page.get_photos(), photos.collect(), |model| {
        page.set_photos(model)
    });
    let list = shop
        .details
        .iter()
        .flat_map(|details| &details.requirements);
    let list = list.map(|[name, minimum, recommended]| Requirement {
        name: name.into(),
        minimum: minimum.into(),
        recommended: recommended.into(),
    });
    sync(page.get_requirements(), list.collect(), |model| {
        page.set_requirements(model);
    });
}

/// O jogo da biblioteca a que a oferta corresponde. Edições e complementos dividem o
/// espaço com o jogo, então deles não dá para saber.
fn owned<'a>(state: &'a State, offer: &Offer) -> Option<&'a str> {
    let mut games = state.games.iter();
    let game = games.find(|g| {
        offer.is_game && g.namespace == offer.namespace && g.addon_of.is_none() && !g.hidden
    })?;
    Some(&game.app_name)
}

/// O que dá para fazer com uma oferta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sale {
    Free,
    Paid,
    PreOrder,
    /// O preço só aparece na página da Epic.
    Unknown,
    Soon,
    Never,
}

fn sale(offer: &Offer, now: DateTime<Utc>) -> Sale {
    let later = |date: Option<DateTime<Utc>>| date.is_some_and(|date| date > now);
    match &offer.price {
        // Já saiu, mas a venda está marcada para daqui a décadas: só vem em pacotes.
        _ if offer.sale.is_some_and(|date| is_far(date, now)) && !later(offer.release) => {
            Sale::Never
        }
        _ if later(offer.sale) => Sale::Soon,
        None => Sale::Unknown,
        Some(price) if price.now == 0 => Sale::Free,
        Some(_) if later(offer.release) => Sale::PreOrder,
        Some(_) => Sale::Paid,
    }
}

/// Preço, preço antigo e desconto, como aparecem na tela.
fn price(offer: &Offer, now: DateTime<Utc>) -> [String; 3] {
    let only = |text: &str| [text.to_owned(), String::new(), String::new()];
    let price = offer.price.clone().unwrap_or_default();
    let text = match sale(offer, now) {
        Sale::Never => return only(translate("Não está à venda")),
        Sale::Soon => return only(translate("Em breve")),
        Sale::Unknown => return only(translate("Preço na página da Epic")),
        Sale::Free => translate("Grátis").to_owned(),
        Sale::Paid | Sale::PreOrder => price.now_text.clone(),
    };
    match price.discount() {
        Some(discount) => [text, price.before_text, format!("-{discount}%")],
        None => only(&text),
    }
}

fn card(state: &State, offer: &Offer, now: DateTime<Utc>) -> StoreItem {
    let picture = offer.image.as_ref();
    let picture = picture
        .and_then(|url| state.store_images.get(url))
        .map(image);
    let [price, before, discount] = price(offer, now);
    StoreItem {
        id: offer.id.as_str().into(),
        title: offer.title.as_str().into(),
        line: "".into(),
        page: "".into(),
        owned: owned(state, offer).is_some(),
        has_image: picture.is_some(),
        image: picture.unwrap_or_default(),
        price: price.into(),
        before: before.into(),
        discount: discount.into(),
    }
}

fn detail(state: &State, offer: &Offer, now: DateTime<Utc>) -> OfferDetail {
    let shop = &state.shop;
    let details = shop.details.as_ref();
    // Os dados da página são mais novos que os da lista.
    let offer = details.map_or(offer, |details| &details.offer);
    let [price, before, discount] = price(offer, now);
    let button = match sale(offer, now) {
        _ if owned(state, offer).is_some() => translate("Ver na loja da Epic"),
        Sale::Free => translate("Resgatar na Epic"),
        Sale::Paid => translate("Comprar na Epic"),
        Sale::PreOrder => translate("Comprar na pré-venda"),
        Sale::Unknown | Sale::Soon | Sale::Never => translate("Ver na loja da Epic"),
    };
    let until = offer.price.as_ref().and_then(|price| price.until);
    let until = until.filter(|_| !discount.is_empty());
    let text = |pick: fn(&Details) -> &String| details.map(pick).cloned().unwrap_or_default();
    let (developer, publisher) = (text(|d| &d.developer), text(|d| &d.publisher));
    let maker = if developer.is_empty() || developer == publisher {
        publisher
    } else if publisher.is_empty() {
        developer
    } else {
        tr!("{developer}, publicado por {publisher}")
    };
    let language = match details.and_then(|details| details.language) {
        None => "",
        Some(Spoken { audio: true, .. }) => translate("Dublado e com texto"),
        Some(Spoken { text: true, .. }) => translate("Só texto e legendas"),
        Some(_) => translate("Não tem"),
    };
    let rating = details.and_then(|details| details.rating);
    OfferDetail {
        title: offer.title.as_str().into(),
        summary: text(|d| &d.summary).into(),
        description: text(|d| &d.description).into(),
        maker: maker.into(),
        release: offer
            .release
            .map(|date| day(date, now))
            .unwrap_or_default()
            .into(),
        rating: rating
            .map(|rating| tr!("{} de 5", i18n::decimal(&format!("{rating:.1}"))))
            .unwrap_or_default()
            .into(),
        language: language.into(),
        price: price.into(),
        before: before.into(),
        discount: discount.into(),
        until: until
            .map(|date| tr!("Promoção até {}", day(date, now)))
            .unwrap_or_default()
            .into(),
        page: offer.page.as_deref().unwrap_or_default().into(),
        button: button.into(),
        owned: owned(state, offer).unwrap_or_default().into(),
        loading: details.is_none() && shop.details_error.is_none(),
        error: shop.details_error.as_deref().unwrap_or_default().into(),
    }
}

/// A Epic marca para daqui a décadas o que não tem data.
fn is_far(date: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    date.year() > now.year() + 5
}

fn day(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
    if is_far(date, now) {
        return translate("Sem data definida").into();
    }
    date.with_timezone(&Local).format(i18n::date()).to_string()
}

#[cfg(test)]
mod tests {
    use epic_rs::api::shop::Price;

    use super::*;

    #[test]
    fn only_what_can_be_taken_now_is_called_free() {
        let now = Utc::now();
        let offer = |price: Option<(u64, u64)>, sale: i64, release: i64| Offer {
            id: String::new(),
            namespace: String::new(),
            title: String::new(),
            is_game: true,
            image: None,
            price: price.map(|(now, before)| Price {
                now,
                before,
                now_text: "R$ 5".into(),
                before_text: "R$ 10".into(),
                until: None,
            }),
            sale: Some(now + chrono::Duration::days(sale)),
            release: Some(now + chrono::Duration::days(release)),
            page: None,
        };
        let shown = |offer: Offer| price(&offer, now)[0].clone();
        assert_eq!(shown(offer(Some((0, 0)), -9, 1)), "Grátis");
        assert_eq!(shown(offer(Some((0, 0)), 30_000, -9)), "Não está à venda");
        assert_eq!(shown(offer(Some((0, 0)), 9, 9)), "Em breve");
        assert_eq!(shown(offer(Some((5, 5)), 30_000, 30_000)), "Em breve");
        assert_eq!(shown(offer(None, -9, -9)), "Preço na página da Epic");
        assert_eq!(sale(&offer(Some((500, 500)), -9, 9), now), Sale::PreOrder);
        let sold = price(&offer(Some((500, 1000)), -9, -9), now);
        assert_eq!(sold, ["R$ 5", "R$ 10", "-50%"]);
    }
}
