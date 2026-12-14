use epic_rs::api::achievements::fetch;
use reqwest::Client;
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, path},
};

fn definition(name: &str, hidden: bool) -> serde_json::Value {
    json!({"achievement": {
        "name": name, "hidden": hidden, "XP": 5, "rarity": {"percent": 10},
        "unlockedDisplayName": format!("{name} feita"), "unlockedDescription": "fim",
        "unlockedIconLink": "https://x/on", "lockedDisplayName": name,
        "lockedDescription": "faça", "lockedIconLink": null
    }})
}

async fn serve(relation: &str, records: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    let list = ["a", "b", "c", "d"].map(|name| definition(name, name == "d"));
    Mock::given(path("/graphql"))
        .and(body_string_contains("productAchievementsRecordBySandbox"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"Achievement": {
            "productAchievementsRecordBySandbox": {"achievements": list}}}})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/graphql"))
        .and(body_string_contains(
            "playerAchievementGameRecordsBySandbox",
        ))
        .and(header("cookie", "EPIC_EG1=segredo"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"PlayerProfile": {"playerProfile": {"relationship": relation}}, "PlayerAchievement": {
            "playerAchievementGameRecordsBySandbox": {"records": records}}}})),
        )
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn unlocked_come_first_and_secrets_stay_secret() {
    let record = |name: &str, unlocked: bool, date: &str, progress: f64| {
        json!({"playerAchievement": {"achievementName": name, "unlocked": unlocked,
            "unlockDate": date, "progress": progress}})
    };
    let server = serve(
        "SELF",
        json!([{"playerAchievements": [
            record("b", false, "N/A", 0.5),
            record("c", true, "2022-12-18T21:35:32.789Z", 1.0),
        ]}]),
    )
    .await;
    let list = fetch(&Client::new(), &server.uri(), "segredo", "conta", "ns")
        .await
        .unwrap();
    let titles: Vec<&str> = list.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["c feita", "b", "a", "Conquista secreta"]);
    assert!(list[0].record.date.is_some() && list[0].icon.is_some());
    assert!(list[1].record.date.is_none() && list[1].icon.is_none());
    assert!(!list[3].description.contains("faça"));
}

#[tokio::test]
async fn refused_records_are_an_error_without_the_token() {
    let server = serve("NONE", serde_json::Value::Null).await;
    let error = fetch(&Client::new(), &server.uri(), "segredo", "conta", "ns")
        .await
        .unwrap_err();
    assert!(!format!("{error:#} {error:?}").contains("segredo"));
}

#[tokio::test]
async fn a_game_never_played_has_nothing_unlocked() {
    let server = serve("SELF", serde_json::Value::Null).await;
    let list = fetch(&Client::new(), &server.uri(), "segredo", "conta", "ns")
        .await
        .unwrap();
    assert_eq!(list.len(), 4);
    assert!(list.iter().all(|item| !item.record.unlocked));
}
