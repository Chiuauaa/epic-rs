use chrono::Utc;
use epic_rs::api::shop::{Collection, Filter, Order, collection, details, search};
use reqwest::Client;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::path};

async fn serve(data: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
        .mount(&server)
        .await;
    server
}

fn offer(id: &str, kind: &str) -> Value {
    json!({
        "title": id, "id": id, "namespace": "ns", "offerType": kind,
        "releaseDate": "2023-10-27T04:00:00.000Z", "productSlug": null,
        "keyImages": [
            {"type": "featuredMedia", "url": "com.epicgames.video://x"},
            {"type": "featuredMedia", "url": "https://x/foto"},
            {"type": "OfferImageWide", "url": "https://x/capa"}
        ],
        "offerMappings": [{"pageSlug": "../ruim"}], "catalogNs": {"mappings": [{"pageSlug": "jogo"}]},
        "price": {
            "totalPrice": {"discountPrice": 5997, "originalPrice": 19990,
                "fmtPrice": {"discountPrice": "R$ 59,97", "originalPrice": "R$ 199,90"}},
            "lineOffers": [{"appliedRules": [{"endDate": "2027-01-07T16:00:00.000Z"}]}]
        }
    })
}

#[tokio::test]
async fn collections_skip_only_the_strange_offers() {
    let mut bundle = offer("b", "DLC");
    bundle["price"] = Value::Null;
    let server = serve(
        json!({"Storefront": {"collectionLayout": {"collectionOffers": [
        offer("a", "BASE_GAME"), {"title": null}, bundle]}}}),
    )
    .await;
    let list = collection(&Client::new(), &server.uri(), Collection::TopSellers)
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[1].price.is_none());
    assert!(list[0].is_game && !list[1].is_game);
    assert_eq!(list[0].image.as_deref(), Some("https://x/capa"));
    assert!(list[0].page.as_deref().unwrap().ends_with("/p/jogo"));
    assert!(list[0].price.as_ref().unwrap().until.is_some());
    let requests: Vec<Request> = server.received_requests().await.unwrap();
    let body: Value = requests[0].body_json().unwrap();
    assert_eq!(body["variables"]["locale"], "pt-BR");

    let empty = serve(json!({"Storefront": {"collectionLayout": null}})).await;
    let result = collection(&Client::new(), &empty.uri(), Collection::Wanted).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn search_sends_only_what_was_chosen() {
    let server = serve(json!({"Catalog": {"searchStore": {
        "paging": {"total": 61}, "elements": [offer("a", "BASE_GAME")]}}}))
    .await;
    let filter = Filter {
        text: " hades ".into(),
        max_price: Some(50),
        order: Order::Newest,
        ..Filter::default()
    };
    let (list, total) = search(&Client::new(), &server.uri(), &filter, 30, Utc::now())
        .await
        .unwrap();
    assert_eq!((list.len(), total), (1, 61));
    let requests: Vec<Request> = server.received_requests().await.unwrap();
    let body: Value = requests[0].body_json().unwrap();
    let variables = &body["variables"];
    assert_eq!(variables["text"], "hades");
    assert_eq!(variables["price"], "[,5000]");
    assert_eq!(variables["start"], 30);
    assert!(variables["until"].as_str().unwrap().starts_with("[,20"));
    assert!(variables.get("tag").is_none() && variables.get("sale").is_none());
}

#[tokio::test]
async fn details_bring_photos_requirements_and_language() {
    let mut main = offer("a", "BASE_GAME");
    main["description"] = json!("resumo");
    main["longDescription"] = json!("<!--text-->\n**texto**");
    main["developerDisplayName"] = json!(null);
    let server = serve(json!({
        "Catalog": {"catalogOffer": main,
            "searchStore": {"elements": [offer("a", "BASE_GAME"), offer("dlc", "DLC")]}},
        "RatingsPolls": {"getProductResult": null},
        "Product": {"sandbox": {"configuration": [{"configs": {
            "supportedAudio": ["English"], "supportedText": ["Portuguese (Brazil)"],
            "technicalRequirements": {"windows": [
                {"title": "Windows Processor", "minimum": "i5", "recommended": null},
                {"title": "CPU", "minimum": "", "recommended": ""},
                {"title": "GPU", "minimum": "GTX 1070", "recommended": "RTX 3060"}]}}}, {}]}}
    }))
    .await;
    let found = details(&Client::new(), &server.uri(), "ns", "a")
        .await
        .unwrap();
    assert_eq!(found.images, ["https://x/foto"]);
    assert_eq!(found.description, "texto");
    assert_eq!((found.developer.as_str(), found.rating), ("", None));
    assert_eq!(found.others.len(), 1);
    let names: Vec<&str> = found
        .requirements
        .iter()
        .map(|item| item[0].as_str())
        .collect();
    assert_eq!(names, ["Processador", "Placa de vídeo"]);
    let portuguese = found.language.unwrap();
    assert!(portuguese.text && !portuguese.audio);
}
