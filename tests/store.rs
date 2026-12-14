use epic_rs::api::store::{fetch_free, signed_in};
use reqwest::Client;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

fn offer(title: &str, slug: &str, start: &str, end: &str, pays: u32) -> Value {
    json!({
        "title": title, "namespace": "ns", "productSlug": slug,
        "keyImages": [{"type": "OfferImageWide", "url": "https://x/larga"}],
        "offerMappings": null, "catalogNs": {"mappings": []},
        "promotions": {"promotionalOffers": [{"promotionalOffers": [{
            "startDate": start, "endDate": end,
            "discountSetting": {"discountType": "PERCENTAGE", "discountPercentage": pays}
        }]}], "upcomingPromotionalOffers": []}
    })
}

#[tokio::test]
async fn keeps_only_what_is_or_will_be_free() {
    let (a, b, c, d) = (
        "2026-12-01T16:00:00.000Z",
        "2026-12-10T16:00:00.000Z",
        "2026-12-17T16:00:00.000Z",
        "2026-12-24T16:00:00.000Z",
    );
    let elements = json!([
        offer("Misterioso", "[]", c, d, 0),
        offer("Agora", "agora/home", b, c, 0),
        offer("Já foi", "x", a, b, 0),
        offer("Só desconto", "x", b, c, 50),
        {"title": "Sem promoção", "namespace": "n", "promotions": null},
        {"estranho": true},
    ]);
    let server = MockServer::start().await;
    Mock::given(path("/freeGamesPromotions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"data": {"Catalog": {"searchStore": {"elements": elements}}}}),
            ),
        )
        .mount(&server)
        .await;
    let now = "2026-12-13T12:00:00Z".parse().unwrap();
    let games = fetch_free(&Client::new(), &server.uri(), now)
        .await
        .unwrap();
    let titles: Vec<_> = games.iter().map(|game| game.title.as_str()).collect();
    assert_eq!(titles, ["Agora", "Misterioso"]);
    assert!(games[0].is_open(now) && !games[1].is_open(now));
    assert_eq!(games[0].page, "https://store.epicgames.com/pt-BR/p/agora");
    assert_eq!(
        games[1].page,
        "https://store.epicgames.com/pt-BR/free-games"
    );
}

#[test]
fn signed_in_address_escapes_the_page() {
    assert_eq!(
        signed_in("https://store.epicgames.com/a?b=c&d", "abc").unwrap(),
        "https://www.epicgames.com/id/exchange?exchangeCode=abc\
         &redirectUrl=https%3A%2F%2Fstore.epicgames.com%2Fa%3Fb%3Dc%26d"
    );
}
