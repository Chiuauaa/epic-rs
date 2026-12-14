//! Assinatura das mensagens: cada uma vai com a chave da conta, registrada na Epic.

use anyhow::{Context, Result, anyhow, ensure};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::i18n::tr;

pub const BASE_URL: &str = "https://publickey-service-prod.ecbc.live.use1a.on.epicgames.com";

/// O que é assinado. A ordem dos campos faz parte do formato.
#[derive(Serialize, Deserialize)]
struct Payload {
    mid: String,
    sid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rid: Option<String>,
    msg: String,
    tst: i64,
    #[serde(default)]
    seq: u32,
    #[serde(default)]
    rec: bool,
    #[serde(default)]
    mts: Vec<Value>,
    #[serde(default)]
    cty: String,
}

/// Chave desta execução, já registrada.
pub struct Signer {
    pair: Ed25519KeyPair,
    certificate: String,
}

impl Signer {
    /// Cria uma chave e registra a parte pública. A privada só existe na memória.
    pub async fn register(http: &Client, token: &str, base: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Answer {
            jwt: String,
        }
        let pair = new_pair()?;
        let key = STANDARD.encode(pair.public_key().as_ref());
        let answer: Answer = http
            .post(format!("{base}/publickey/v2/publickey/"))
            .bearer_auth(token)
            .json(&json!({ "algorithm": "ed25519", "key": key }))
            .send()
            .await
            .context(tr!("não consegui registrar a chave das mensagens"))?
            .error_for_status()
            .context(tr!("a Epic recusou a chave das mensagens"))?
            .json()
            .await
            .context(tr!("o serviço de chaves respondeu num formato inesperado"))?;
        Ok(Self {
            pair,
            certificate: answer.jwt,
        })
    }

    /// Corpo pronto para enviar. `room` falta na primeira mensagem a alguém.
    pub fn sign(
        &self,
        id: &str,
        sender: &str,
        room: Option<&str>,
        words: &str,
        at: DateTime<Utc>,
    ) -> Result<Value> {
        let payload = STANDARD.encode(serde_json::to_vec(&Payload {
            mid: id.to_owned(),
            sid: sender.to_owned(),
            rid: room.map(str::to_owned),
            msg: words.to_owned(),
            tst: at.timestamp_millis(),
            seq: 1,
            rec: false,
            mts: Vec::new(),
            cty: "Persistent".into(),
        })?);
        let signature = self.pair.sign(&signed(&payload));
        Ok(json!({
            "message": { "body": payload },
            "metadata": {
                "Sig": STANDARD.encode(signature),
                "Pub": self.certificate,
                "TmV": "2",
            },
        }))
    }
}

fn new_pair() -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::generate().map_err(|_| anyhow!(tr!("não consegui criar a chave das mensagens")))
}

/// A assinatura cobre o texto e um zero no fim.
fn signed(payload: &str) -> Vec<u8> {
    let mut bytes = payload.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// Chaves com que a Epic garante de quem é cada chave.
#[derive(Default)]
pub struct Verifier {
    keys: Vec<(String, Vec<u8>)>,
}

impl Verifier {
    pub async fn fetch(http: &Client, token: &str, base: &str) -> Result<Self> {
        let answer: Value = http
            .get(format!("{base}/publickey/v2/publickey/signing"))
            .bearer_auth(token)
            .send()
            .await
            .context(tr!("não consegui buscar as chaves da Epic"))?
            .error_for_status()
            .context(tr!("a Epic recusou a consulta das chaves"))?
            .json()
            .await
            .context(tr!("o serviço de chaves respondeu num formato inesperado"))?;
        let keys = answer["keys"].as_array().into_iter().flatten();
        let keys: Vec<_> = keys
            .filter(|key| key["crv"] == "Ed25519")
            .filter_map(|key| {
                let bytes = URL_SAFE_NO_PAD.decode(key["x"].as_str()?).ok()?;
                Some((key["kid"].as_str()?.to_owned(), bytes))
            })
            .collect();
        ensure!(
            !keys.is_empty(),
            tr!("o serviço de chaves respondeu num formato inesperado")
        );
        Ok(Self { keys })
    }

    /// Confere a mensagem e devolve o texto. Os erros são só para o registro.
    pub fn open(&self, body: &str, metadata: &Value, sender: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Claims {
            account_id: String,
            kid: String,
            key: String,
        }
        let certificate = metadata["Pub"].as_str().context("sem certificado")?;
        let (content, seal) = certificate.rsplit_once('.').context("certificado")?;
        let (_, claims) = content.split_once('.').context("certificado")?;
        let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
        let (_, epic) = self
            .keys
            .iter()
            .find(|(kid, _)| *kid == claims.kid)
            .context("chave da Epic desconhecida")?;
        // A validade não conta: o histórico tem mensagens de chaves já vencidas.
        verify(epic, content.as_bytes(), &URL_SAFE_NO_PAD.decode(seal)?)?;
        ensure!(claims.account_id == sender, "certificado de outra conta");
        let signature = STANDARD.decode(metadata["Sig"].as_str().context("sem assinatura")?)?;
        verify(&STANDARD.decode(claims.key)?, &signed(body), &signature)?;
        let payload: Payload = serde_json::from_slice(&STANDARD.decode(body)?)?;
        ensure!(payload.sid == sender, "mensagem de outra conta");
        Ok(payload.msg)
    }
}

fn verify(key: &[u8], content: &[u8], signature: &[u8]) -> Result<()> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(content, signature)
        .map_err(|_| anyhow!("assinatura não confere"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uma "Epic" de mentira, que certifica a chave de `account`.
    fn people(account: &str) -> (Signer, Verifier) {
        let epic = new_pair().unwrap();
        let pair = new_pair().unwrap();
        let claims = json!({ "account_id": account, "kid": "1",
            "key": STANDARD.encode(pair.public_key().as_ref()) });
        let content = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA","typ":"JWT"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let seal = URL_SAFE_NO_PAD.encode(epic.sign(content.as_bytes()));
        let verifier = Verifier {
            keys: vec![("1".into(), epic.public_key().as_ref().to_vec())],
        };
        let certificate = format!("{content}.{seal}");
        (Signer { pair, certificate }, verifier)
    }

    #[test]
    fn a_signed_message_opens_and_a_changed_one_does_not() {
        let (signer, verifier) = people("ana");
        let sent = signer
            .sign("m", "ana", Some("sala"), "olá, ação!", Utc::now())
            .unwrap();
        let body = sent["message"]["body"].as_str().unwrap();
        let open = |body: &str, sender: &str| verifier.open(body, &sent["metadata"], sender);
        assert_eq!(open(body, "ana").unwrap(), "olá, ação!");
        // Outra pessoa não pode assinar por ela, nem mudar o texto.
        assert!(open(body, "bia").is_err());
        let other = signer.sign("m", "ana", None, "tchau", Utc::now()).unwrap();
        assert!(open(other["message"]["body"].as_str().unwrap(), "ana").is_err());
        let (_, stranger) = people("ana");
        assert!(stranger.open(body, &sent["metadata"], "ana").is_err());
    }

    #[test]
    fn the_payload_keeps_the_order_the_epic_expects() {
        let (signer, _) = people("ana");
        let at = DateTime::from_timestamp_millis(1_792_001_306_956).unwrap();
        let decode = |sent: Value| {
            let body = STANDARD.decode(sent["message"]["body"].as_str().unwrap());
            String::from_utf8(body.unwrap()).unwrap()
        };
        assert_eq!(
            decode(signer.sign("m", "ana", Some("r"), "oi", at).unwrap()),
            r#"{"mid":"m","sid":"ana","rid":"r","msg":"oi","tst":1792001306956,"seq":1,"rec":false,"mts":[],"cty":"Persistent"}"#
        );
        let first = decode(signer.sign("m", "ana", None, "oi", at).unwrap());
        assert!(!first.contains("rid"));
    }
}
