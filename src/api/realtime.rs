//! Conexão por onde a Epic avisa na hora: mensagens, amigos e presença.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::time::{interval, timeout};
use tokio_tungstenite::{
    Connector, connect_async_tls_with_config,
    tungstenite::{self, client::IntoClientRequest},
};
use uuid::Uuid;

use super::{
    signature::Verifier,
    social::{self, Message, Presence},
};
use crate::i18n::tr;

pub const URL: &str = "wss://connect.ol.epicgames.com/";
const HEARTBEAT: Duration = Duration::from_secs(45);
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Código da conexão, usado para aparecer conectado.
    Connected(String),
    Message {
        conversation: String,
        message: Message,
    },
    Presence(String, Presence),
    /// A lista de amigos ou de pedidos mudou.
    Friends,
    /// Alguma conversa mudou: lida, criada, apagada, com outros membros.
    Conversations,
}

/// Escuta até a conexão cair, entregando cada aviso. Sempre termina com o motivo.
pub async fn listen(
    token: &str,
    account: &str,
    verifier: &Verifier,
    mut on_event: impl FnMut(Event),
) -> Result<()> {
    // Os erros daqui podem citar o endereço, que leva a sessão: ficam de fora.
    let lost = || anyhow!(tr!("a conexão com os amigos caiu"));
    let request = format!("{URL}?auth-token={token}")
        .into_client_request()
        .map_err(|_| lost())?;
    let connect = connect_async_tls_with_config(request, None, false, Some(connector()?));
    let (socket, _) = timeout(PATIENCE, connect)
        .await
        .map_err(|_| lost())?
        .map_err(|error| match error {
            tungstenite::Error::Http(answer) => anyhow!("HTTP {}", answer.status()).context(lost()),
            other => {
                // O texto do erro pode trazer o endereço, com a sessão dentro.
                tracing::debug!("conexão recusada: {:?}", std::mem::discriminant(&other));
                lost()
            }
        })?;
    let (mut output, mut input) = socket.split();
    let hello = "CONNECT\naccept-version:1.2,1.1,1.0\nheart-beat:45000,0\n\n\0".to_owned();
    let subscribe = format!(
        "SUBSCRIBE\nid:sub-0\ndestination:{}/account/{account}\n\n\0",
        Uuid::new_v4()
    );
    output.send(hello.into()).await.map_err(|_| lost())?;

    let mut heartbeat = interval(HEARTBEAT);
    heartbeat.tick().await;
    loop {
        let frame = tokio::select! {
            _ = heartbeat.tick() => {
                output.send("\n".to_owned().into()).await.map_err(|_| lost())?;
                continue;
            }
            frame = input.next() => frame.context(lost())?.map_err(|_| lost())?,
        };
        let bytes = match &frame {
            tungstenite::Message::Text(text) => text.as_bytes(),
            tungstenite::Message::Binary(bytes) => bytes,
            tungstenite::Message::Close(why) => {
                tracing::debug!("a Epic fechou a conexão: {why:?}");
                bail!(lost())
            }
            _ => continue,
        };
        let Some((command, body)) = parse(bytes) else {
            continue;
        };
        match command {
            "CONNECTED" => {
                let subscribe = subscribe.clone().into();
                output.send(subscribe).await.map_err(|_| lost())?;
            }
            "MESSAGE" => {
                if let Some(event) = serde_json::from_str(body)
                    .ok()
                    .and_then(|body| event(&body, verifier))
                {
                    on_event(event);
                }
            }
            "ERROR" => {
                tracing::debug!("a Epic encerrou a conexão: {body}");
                bail!(lost())
            }
            _ => {}
        }
    }
}

/// O mesmo TLS do resto do programa.
fn connector() -> Result<Connector> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

/// Comando e corpo de um quadro STOMP. Um quadro vazio é só sinal de vida.
fn parse(bytes: &[u8]) -> Option<(&str, &str)> {
    let frame = std::str::from_utf8(bytes).ok()?;
    let frame = frame.trim_end_matches(['\0', '\n', '\r']).trim_start();
    let command = frame.lines().next().filter(|line| !line.is_empty())?;
    let body = frame
        .split_once("\r\n\r\n")
        .or_else(|| frame.split_once("\n\n"))
        .map_or("", |(_, body)| body);
    Some((command, body.trim_end_matches('\0')))
}

fn event(body: &Value, verifier: &Verifier) -> Option<Event> {
    let payload = &body["payload"];
    let kind = body["type"].as_str()?;
    Some(match kind {
        "core.connect.v1.connected" => {
            let id = body["connectionId"].as_str();
            Event::Connected(id.or(payload["connectionId"].as_str())?.to_owned())
        }
        "presence.v1.UPDATE" => {
            let (id, presence) = social::presence(payload)?;
            Event::Presence(id, presence)
        }
        "social.chat.v1.NEW_MESSAGE" => Event::Message {
            conversation: payload["conversation"]["conversationId"].as_str()?.into(),
            message: social::message(&payload["message"], verifier)?,
        },
        _ if kind.starts_with("social.chat.v1.") => Event::Conversations,
        _ if kind.starts_with("friends.v1.") => Event::Friends,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frames_are_split_into_command_and_body() {
        let frame = b"MESSAGE\nsubscription:sub-0\ncontent-type:application/json\n\n{\"a\":1}\0";
        assert_eq!(parse(frame), Some(("MESSAGE", "{\"a\":1}")));
        assert_eq!(
            parse(b"CONNECTED\nversion:1.2\n\n\0"),
            Some(("CONNECTED", ""))
        );
        assert_eq!(parse(b"\n"), None);
    }

    #[test]
    fn events_are_sorted_by_kind() {
        let read = |kind: &str, payload: Value| {
            let body = json!({ "type": kind, "connectionId": "c", "payload": payload });
            event(&body, &Verifier::default())
        };
        assert_eq!(
            read("core.connect.v1.connected", Value::Null),
            Some(Event::Connected("c".into()))
        );
        assert_eq!(
            read("friends.v1.FRIENDSHIP_REQUEST", json!({})),
            Some(Event::Friends)
        );
        assert_eq!(
            read("social.chat.v1.MESSAGE_READ", json!({})),
            Some(Event::Conversations)
        );
        assert_eq!(read("party.v2.PARTY_UPDATED", json!({})), None);
        // Sem assinatura que confira, a mensagem não aparece.
        assert_eq!(read("social.chat.v1.NEW_MESSAGE", json!({})), None);
    }
}
