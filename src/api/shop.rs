//! Vitrine da loja: coleções, busca e a página de cada jogo. Só leitura; comprar
//! e resgatar continua sendo na página da Epic.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::i18n::{self, tr, translate};

pub use super::graphql::BASE_URL;
use super::{graphql, store};

/// Quantas ofertas vêm por vez numa busca.
pub const PAGE: usize = 30;

const OFFER: &str = "fragment offer on CatalogOffer {
  title id namespace offerType releaseDate effectiveDate productSlug
  keyImages { type url }
  offerMappings { pageSlug }
  catalogNs { mappings(pageType: \"productHome\") { pageSlug } }
  price(country: \"BR\") {
    totalPrice { discountPrice originalPrice fmtPrice(locale: $locale) { discountPrice originalPrice } }
    lineOffers { appliedRules { endDate } }
  }
}";

/// Coleções montadas pela própria loja.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Collection {
    TopSellers,
    NewReleases,
    MostPlayed,
    BestRated,
    Wanted,
}

impl Collection {
    pub const ALL: [Self; 5] = [
        Self::TopSellers,
        Self::NewReleases,
        Self::MostPlayed,
        Self::BestRated,
        Self::Wanted,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::TopSellers => translate("Mais vendidos"),
            Self::NewReleases => translate("Lançamentos em alta"),
            Self::MostPlayed => translate("Mais jogados"),
            Self::BestRated => translate("Mais bem avaliados"),
            Self::Wanted => translate("Mais aguardados"),
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::TopSellers => "top-sellers",
            Self::NewReleases => "top-new-releases",
            Self::MostPlayed => "most-played",
            Self::BestRated => "top-player-reviewed",
            Self::Wanted => "top-wishlisted",
        }
    }
}

/// Gêneros da loja, com o código de cada um.
pub const GENRES: [(&str, &str); 10] = [
    ("Ação", "1216"),
    ("Aventura", "1117"),
    ("RPG", "1367"),
    ("Tiro", "1210"),
    ("Estratégia", "1115"),
    ("Simulação", "1393"),
    ("Sobrevivência", "1080"),
    ("Indie", "1263"),
    ("Casual", "1296"),
    ("Cooperativo", "1264"),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Relevance,
    Newest,
    Cheapest,
    Title,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub text: String,
    /// Código do gênero.
    pub genre: Option<&'static str>,
    pub on_sale: bool,
    /// Preço máximo, em reais.
    pub max_price: Option<u32>,
    pub order: Order,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && *self
                == Self {
                    text: self.text.clone(),
                    ..Self::default()
                }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub id: String,
    pub namespace: String,
    pub title: String,
    /// É o jogo em si, e não uma edição ou um complemento.
    pub is_game: bool,
    pub image: Option<String>,
    /// Alguns pacotes só têm preço na página da Epic.
    pub price: Option<Price>,
    /// Quando começa a ser vendida. Uma data distante quer dizer que não é.
    pub sale: Option<DateTime<Utc>>,
    pub release: Option<DateTime<Utc>>,
    /// Página na loja, se houver.
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Price {
    /// Em centavos.
    pub now: u64,
    pub before: u64,
    pub now_text: String,
    pub before_text: String,
    /// Fim da promoção.
    pub until: Option<DateTime<Utc>>,
}

impl Price {
    /// Desconto em %, se houver.
    pub fn discount(&self) -> Option<u64> {
        (self.now < self.before).then(|| 100 - (self.now * 100).div_ceil(self.before))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    pub offer: Offer,
    pub summary: String,
    pub description: String,
    pub developer: String,
    pub publisher: String,
    pub images: Vec<String>,
    /// Nota dos jogadores, de 0 a 5.
    pub rating: Option<f64>,
    /// Nome, mínimo e recomendado.
    pub requirements: Vec<[String; 3]>,
    /// No idioma do programa.
    pub language: Option<Spoken>,
    /// Edições e complementos.
    pub others: Vec<Offer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spoken {
    pub audio: bool,
    pub text: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOffer {
    title: String,
    id: String,
    namespace: String,
    offer_type: Option<String>,
    release_date: Option<DateTime<Utc>>,
    effective_date: Option<DateTime<Utc>>,
    product_slug: Option<String>,
    #[serde(default)]
    key_images: Option<Vec<RawImage>>,
    #[serde(default)]
    offer_mappings: Option<Vec<Mapping>>,
    catalog_ns: Option<Namespace>,
    price: Option<RawPrice>,
}

#[derive(Deserialize)]
struct RawImage {
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mapping {
    page_slug: Option<String>,
}

#[derive(Deserialize)]
struct Namespace {
    mappings: Option<Vec<Mapping>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPrice {
    total_price: Option<Total>,
    line_offers: Option<Vec<Line>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Total {
    discount_price: u64,
    original_price: u64,
    fmt_price: Option<Texts>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Texts {
    discount_price: String,
    original_price: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    applied_rules: Option<Vec<Rule>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    end_date: Option<DateTime<Utc>>,
}

impl RawOffer {
    fn into_offer(self) -> Offer {
        let images = self.key_images.unwrap_or_default();
        let mappings = self.offer_mappings.into_iter().flatten();
        let home = self.catalog_ns.and_then(|namespace| namespace.mappings);
        let slug = mappings
            .chain(home.into_iter().flatten())
            .filter_map(|mapping| mapping.page_slug)
            .chain(self.product_slug)
            .map(|slug| slug.trim_end_matches("/home").to_owned())
            .find(|slug| store::is_slug(slug));
        Offer {
            image: [
                "OfferImageWide",
                "DieselStoreFrontWide",
                "featuredMedia",
                "Thumbnail",
            ]
            .iter()
            .flat_map(|kind| images.iter().filter(move |image| image.kind == *kind))
            .map(|image| &image.url)
            .find(|url| url.starts_with("https://"))
            .cloned(),
            is_game: self.offer_type.as_deref() == Some("BASE_GAME"),
            price: self.price.and_then(RawPrice::into_price),
            sale: self.effective_date,
            page: slug.map(|slug| store::page(&slug)),
            release: self.release_date,
            id: self.id,
            namespace: self.namespace,
            title: self.title,
        }
    }
}

impl RawPrice {
    fn into_price(self) -> Option<Price> {
        let total = self.total_price?;
        let rules = self.line_offers.into_iter().flatten();
        let rules = rules.filter_map(|line| line.applied_rules).flatten();
        let (now_text, before_text) = total
            .fmt_price
            .map(|texts| (texts.discount_price, texts.original_price))
            .unwrap_or_default();
        Some(Price {
            now: total.discount_price,
            before: total.original_price,
            now_text,
            before_text,
            until: rules.filter_map(|rule| rule.end_date).min(),
        })
    }
}

fn locale() -> &'static str {
    i18n::current().epic()
}

/// As ofertas de uma lista. Uma estranha não esconde as outras.
fn offers(list: Option<&Value>) -> Vec<Offer> {
    let list = list.and_then(Value::as_array).into_iter().flatten();
    list.filter_map(|offer| RawOffer::deserialize(offer).ok())
        .map(RawOffer::into_offer)
        .collect()
}

pub async fn collection(http: &Client, base: &str, which: Collection) -> Result<Vec<Offer>> {
    let query = format!(
        "{OFFER} query($slug: String, $locale: String) {{ Storefront {{
            collectionLayout(locale: $locale, slug: $slug) {{ collectionOffers {{ ...offer }} }}
        }} }}"
    );
    // O idioma só vale como variável; escrito na consulta, a lista vem vazia.
    let variables = json!({ "slug": which.slug(), "locale": locale() });
    let data = graphql::ask(http, base, None, &query, &variables).await?;
    let list = data
        .pointer("/Storefront/collectionLayout/collectionOffers")
        .filter(|list| list.is_array())
        .context(tr!("a loja não mostrou esta lista"))?;
    Ok(offers(Some(list)))
}

/// Uma parte do resultado, a partir da posição `start`, e o total encontrado.
pub async fn search(
    http: &Client,
    base: &str,
    filter: &Filter,
    start: usize,
    now: DateTime<Utc>,
) -> Result<(Vec<Offer>, usize)> {
    let query = format!(
        "{OFFER} query($locale: String, $text: String, $tag: String, $sale: Boolean, $price: String, $by: String,
            $dir: String, $until: String, $start: Int, $count: Int) {{
          Catalog {{ searchStore(country: \"BR\", locale: $locale, category: \"games/edition/base\",
            keywords: $text, tag: $tag, onSale: $sale, priceRange: $price, sortBy: $by, sortDir: $dir,
            releaseDate: $until, start: $start, count: $count) {{
              paging {{ total }} elements {{ ...offer }} }} }}
        }}"
    );
    let (by, dir) = match filter.order {
        Order::Relevance => (None, None),
        Order::Newest => (Some("releaseDate"), Some("DESC")),
        Order::Cheapest => (Some("currentPrice"), Some("ASC")),
        Order::Title => (Some("title"), Some("ASC")),
    };
    // Sem isto, os primeiros seriam jogos sem data, marcados para daqui a muitos anos.
    let until = (filter.order == Order::Newest)
        .then(|| format!("[,{}]", now.format("%Y-%m-%dT%H:%M:%S.000Z")));
    let text = filter.text.trim();
    let mut variables = json!({ "start": start, "count": PAGE, "locale": locale() });
    let optional = [
        ("text", (!text.is_empty()).then(|| json!(text))),
        ("tag", filter.genre.map(|genre| json!(genre))),
        ("sale", filter.on_sale.then_some(json!(true))),
        (
            "price",
            filter
                .max_price
                .map(|max| json!(format!("[,{}]", max * 100))),
        ),
        ("by", by.map(|by| json!(by))),
        ("dir", dir.map(|dir| json!(dir))),
        ("until", until.map(|until| json!(until))),
    ];
    for (name, value) in optional {
        if let Some(value) = value {
            variables[name] = value;
        }
    }
    let data = graphql::ask(http, base, None, &query, &variables).await?;
    let found = data
        .pointer("/Catalog/searchStore")
        .filter(|found| found.is_object())
        .context(tr!("a loja não respondeu à busca"))?;
    let total = found.pointer("/paging/total").and_then(Value::as_u64);
    Ok((
        offers(found.get("elements")),
        total.and_then(|total| total.try_into().ok()).unwrap_or(0),
    ))
}

pub async fn details(http: &Client, base: &str, namespace: &str, id: &str) -> Result<Details> {
    let query = format!(
        "{OFFER} query($locale: String!, $ns: String!, $id: String!) {{
          Catalog {{
            catalogOffer(namespace: $ns, id: $id, locale: $locale) {{
              ...offer description longDescription developerDisplayName publisherDisplayName
            }}
            searchStore(country: \"BR\", locale: $locale, namespace: $ns, count: 40,
              category: \"games/edition|addons|digitalextras\") {{ elements {{ ...offer }} }}
          }}
          RatingsPolls {{ getProductResult(sandboxId: $ns, locale: $locale) {{ averageRating }} }}
          Product {{ sandbox(sandboxId: $ns) {{ configuration {{ ... on StoreConfiguration {{ configs {{
            supportedAudio supportedText
            technicalRequirements {{ windows {{ title minimum recommended }} }}
          }} }} }} }} }}
        }}"
    );
    let variables = json!({ "ns": namespace, "id": id, "locale": locale() });
    let data = graphql::ask(http, base, None, &query, &variables).await?;
    let raw = data
        .pointer("/Catalog/catalogOffer")
        .filter(|offer| offer.is_object())
        .context(tr!("a loja não tem mais esta página"))?;
    let text = |name: &str| raw[name].as_str().unwrap_or_default().trim().to_owned();
    let offer = RawOffer::deserialize(raw)
        .context(tr!("a loja respondeu num formato inesperado"))?
        .into_offer();
    let images = raw["keyImages"].as_array().into_iter().flatten();
    let images = images
        .filter(|image| {
            let kind = image["type"].as_str();
            kind.is_some_and(|kind| ["featuredMedia", "GalleryImage"].contains(&kind))
        })
        .filter_map(|image| image["url"].as_str())
        // Os vídeos vêm com outro tipo de endereço.
        .filter(|url| url.starts_with("https://"))
        .map(str::to_owned);
    let configs: Vec<&Value> = data
        .pointer("/Product/sandbox/configuration")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("configs"))
        .collect();
    let mut others = offers(data.pointer("/Catalog/searchStore/elements"));
    others.retain(|other| other.id != id);
    Ok(Details {
        summary: text("description"),
        description: plain(&text("longDescription")),
        developer: text("developerDisplayName"),
        publisher: text("publisherDisplayName"),
        images: images.collect(),
        rating: data
            .pointer("/RatingsPolls/getProductResult/averageRating")
            .and_then(Value::as_f64)
            .filter(|rating| *rating > 0.0),
        requirements: requirements(&configs),
        language: spoken(&configs),
        others,
        offer,
    })
}

fn requirements(configs: &[&Value]) -> Vec<[String; 3]> {
    let mut found: Vec<[String; 3]> = Vec::new();
    let lists = configs
        .iter()
        .filter_map(|config| config.pointer("/technicalRequirements/windows")?.as_array());
    for item in lists.flatten() {
        let [title, minimum, recommended] = ["title", "minimum", "recommended"]
            .map(|name| item[name].as_str().unwrap_or_default().trim());
        if minimum.is_empty() && recommended.is_empty() {
            continue;
        }
        let name = match title.trim_start_matches("Windows ") {
            "OS" | "OS version" | "OS Version" => translate("Sistema"),
            "Processor" | "CPU" => translate("Processador"),
            "Memory" | "RAM" => translate("Memória"),
            "Storage" | "HDD" => translate("Espaço"),
            "Graphics" | "GPU" | "Graphics Card" => translate("Placa de vídeo"),
            "Sound" | "Sound Card" => translate("Som"),
            "Additional Notes" | "Notes" | "Other" => translate("Observações"),
            other => other,
        };
        if !found.iter().any(|known| known[0] == name) {
            found.push([name, minimum, recommended].map(str::to_owned));
        }
    }
    found
}

/// `None` se a loja não informa os idiomas.
fn spoken(configs: &[&Value]) -> Option<Spoken> {
    let languages = |name: &str| -> Vec<&str> {
        let lists = configs.iter().filter_map(|config| config[name].as_array());
        lists.flatten().filter_map(Value::as_str).collect()
    };
    let (audio, text) = (languages("supportedAudio"), languages("supportedText"));
    let has = |list: &[&str]| {
        list.iter()
            .any(|name| name.starts_with(i18n::current().epic_name()))
    };
    (!audio.is_empty() || !text.is_empty()).then(|| Spoken {
        audio: has(&audio),
        text: has(&text),
    })
}

/// Tira imagens e marcas de formatação da descrição, deixando os parágrafos.
fn plain(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in without_tags(text).lines() {
        let line = line.trim();
        let ruler = line.len() > 2 && line.bytes().all(|byte| b"=-*_".contains(&byte));
        let picture = line.starts_with("![");
        if ruler || picture {
            continue;
        }
        let line = line
            .trim_start_matches('#')
            .replace("**", "")
            .replace("__", "");
        let line = match line
            .trim()
            .strip_prefix("* ")
            .or(line.trim().strip_prefix("- "))
        {
            Some(item) => format!("• {}", item.trim()),
            None => line.trim().to_owned(),
        };
        // No máximo uma linha vazia entre parágrafos.
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    unescape(lines.join("\n").trim())
}

/// Tira a barra que protege um sinal, como em `1899\.`.
fn unescape(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        let escapes = char == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation);
        clean.push(if escapes {
            chars.next().unwrap_or(char)
        } else {
            char
        });
    }
    clean
}

fn without_tags(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        clean.push_str(&rest[..start]);
        let tag = &rest[start..];
        let is_tag = tag[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c));
        match tag.find('>').filter(|_| is_tag) {
            Some(end) => {
                if tag.starts_with("<br") || tag.starts_with("</p") {
                    clean.push('\n');
                }
                rest = &tag[end + 1..];
            }
            None => {
                clean.push('<');
                rest = &tag[1..];
            }
        }
    }
    clean + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_lose_the_markup_and_keep_the_text() {
        let text = "<!--text-->\n![Gif](https://x/a.gif)\n\nTítulo\n=====\n\n\nUm **bom** jogo<br>com 1 < 2 em 1899\\.\n* um\n## Dois";
        assert_eq!(
            plain(text),
            "Título\n\nUm bom jogo\ncom 1 < 2 em 1899.\n• um\nDois"
        );
    }

    #[test]
    fn discounts_match_the_ones_in_the_store() {
        let price = |now, before| Price {
            now,
            before,
            ..Price::default()
        };
        assert_eq!(price(5997, 19990).discount(), Some(70));
        assert_eq!(price(7475, 29900).discount(), Some(75));
        assert_eq!(price(0, 1000).discount(), Some(100));
        assert_eq!(price(1000, 1000).discount(), None);
        assert_eq!(price(0, 0).discount(), None);
    }
}
