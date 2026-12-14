use epic_rs::{
    api::library::fetch_library_from,
    library::{GameEntry, find_game},
};
use reqwest::Client;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

const ITEMS: &str = "/library/api/public/items";

fn page(names: &[&str], cursor: Option<&str>) -> Value {
    let records: Vec<Value> = names
        .iter()
        .map(|name| json!({"appName": name, "catalogItemId": name, "namespace": "ns"}))
        .collect();
    json!({"records": records, "responseMetadata": {"nextCursor": cursor}})
}

#[tokio::test]
async fn follows_every_page() {
    let server = MockServer::start().await;
    // O cursor tem caracteres que precisam ser escapados na URL.
    for (cursor, body) in [
        ("a+b/c=", page(&["dois"], Some("fim"))),
        ("fim", page(&["tres"], None)),
    ] {
        Mock::given(method("GET"))
            .and(path(ITEMS))
            .and(query_param("cursor", cursor))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(ITEMS))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(&["um"], Some("a+b/c="))))
        .expect(1)
        .mount(&server)
        .await;

    let items = fetch_library_from(&Client::new(), "token", &server.uri())
        .await
        .unwrap();
    let names: Vec<_> = items.iter().map(|item| item.app_name.as_str()).collect();
    assert_eq!(names, ["um", "dois", "tres"]);
}

#[tokio::test]
async fn repeated_cursor_is_an_error_not_a_loop() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(&["um"], Some("igual"))))
        .expect(2)
        .mount(&server)
        .await;
    assert!(
        fetch_library_from(&Client::new(), "token", &server.uri())
            .await
            .is_err()
    );
}

#[test]
fn finds_game_by_code_name_or_unique_fragment() {
    let games = [
        ("a1", "LISA"),
        ("a2", "LISA: The Joyful"),
        ("a3", "Pokémon™ Azul"),
    ]
    .map(|(code, title)| GameEntry {
        title: title.into(),
        app_name: code.into(),
        ..GameEntry::default()
    });
    let code = |query| find_game(&games, query).map(|game| game.app_name.as_str());
    assert_eq!(code("a2").unwrap(), "a2");
    // O nome exato vence o trecho.
    assert_eq!(code("lisa").unwrap(), "a1");
    assert_eq!(code("POKÉMON").unwrap(), "a3");
    assert!(code("lis").unwrap_err().to_string().contains("a2"));
    assert!(code("nada").is_err());
    assert!(code(" ").is_err());
}

#[test]
fn addons_and_hidden_items_are_not_games() {
    let item = |value: Value| -> epic_rs::api::catalog::CatalogItem {
        let mut base = json!({"id": "i", "title": "t", "namespace": "n"});
        base.as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    };
    let game = item(json!({
        "categories": [{"path": "public"}, {"path": "games"}],
        "keyImages": [
            {"type": "Thumbnail", "url": "https://x/t"},
            {"type": "DieselGameBoxTall", "url": "https://x/alta"},
            {"type": "DieselGameBox", "url": "file:///etc/passwd"}
        ]
    }));
    assert!(game.is_game());
    assert_eq!(game.tall_image(), Some("https://x/alta"));
    assert_eq!(game.wide_image(), None);
    for other in [
        json!({"categories": [{"path": "hidden"}]}),
        json!({"categories": [{"path": "addons"}]}),
        json!({"categories": [{"path": "games"}], "mainGameItem": {"id": "x"}}),
    ] {
        assert!(!item(other).is_game());
    }
}

#[test]
fn damaged_cache_counts_as_empty() {
    use epic_rs::library::{load_cached, save_cached};
    let dir = tempfile::TempDir::new().unwrap();
    assert!(load_cached(dir.path()).is_empty());
    let games = vec![GameEntry {
        title: "Jogo".into(),
        ..GameEntry::default()
    }];
    save_cached(dir.path(), &games).unwrap();
    assert_eq!(load_cached(dir.path()), games);
    std::fs::write(dir.path().join("library.json"), "{").unwrap();
    assert!(load_cached(dir.path()).is_empty());
}

#[tokio::test]
async fn playtime_is_read_by_account() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path(
        "/library/api/public/playtime/account/conta/all",
    ))
    .respond_with(
        wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"accountId": "conta", "artifactId": "A", "totalTime": 9473},
            {"accountId": "conta", "artifactId": "B"}
        ])),
    )
    .mount(&server)
    .await;
    let http = reqwest::Client::new();
    let times = epic_rs::api::playtime::fetch(&http, "token", &server.uri(), "conta")
        .await
        .unwrap();
    assert_eq!((times["A"], times["B"]), (9473, 0));
}

#[tokio::test]
async fn one_unknown_item_does_not_hide_the_others() {
    let server = MockServer::start().await;
    Mock::given(path("/catalog/api/shared/bulk/items"))
        .respond_with(|request: &wiremock::Request| {
            let ids: Vec<String> = request
                .url
                .query_pairs()
                .filter(|(key, _)| key == "id")
                .map(|(_, id)| id.into_owned())
                .collect();
            if ids.iter().any(|id| id == "sumiu") {
                return ResponseTemplate::new(404);
            }
            let items: serde_json::Map<String, Value> = ids
                .into_iter()
                .map(|id| {
                    (
                        id.clone(),
                        json!({"id": id, "title": id, "namespace": "ns"}),
                    )
                })
                .collect();
            ResponseTemplate::new(200).set_body_json(items)
        })
        .mount(&server)
        .await;
    let names: Vec<String> = (0..90).map(|number| format!("jogo{number}")).collect();
    let mut ids: Vec<&str> = names.iter().map(String::as_str).collect();
    ids.insert(57, "sumiu");
    let found = epic_rs::api::catalog::fetch(&Client::new(), "token", &server.uri(), &ids)
        .await
        .unwrap();
    assert_eq!(found.len(), 90);
    assert!(!found.contains_key("sumiu"));
}
