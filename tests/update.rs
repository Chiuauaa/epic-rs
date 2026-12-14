use epic_rs::api::{http_client, update::newer};
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

async fn found(tag: &str) -> Option<String> {
    let server = MockServer::start().await;
    Mock::given(path("/repos/Chiuauaa/epic-rs/releases/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "tag_name": tag })))
        .mount(&server)
        .await;
    newer(&http_client().unwrap(), &server.uri(), "0.9.0")
        .await
        .unwrap()
}

#[tokio::test]
async fn only_a_newer_final_version_is_announced() {
    // Por número, e não por texto: 10 vem depois de 9.
    assert_eq!(found("v0.10.0").await.as_deref(), Some("0.10.0"));
    for tag in ["v0.9.0", "v0.8.9", "v1.0.0-beta", "nightly", "v1.0"] {
        assert_eq!(found(tag).await, None, "{tag}");
    }
}
