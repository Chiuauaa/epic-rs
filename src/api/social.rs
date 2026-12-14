//! Amigos, presença e conversas da conta.

use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use uuid::Uuid;

use super::signature::{Signer, Verifier};
use crate::i18n::tr;

pub const BASE_URL: &str = "https://api.epicgames.dev";
const PRESENCE_URL: &str = "https://presence-public-service-prod.ol.epicgames.com";
/// Contas por consulta de nomes.
const NAMES: usize = 100;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// Apelido que a pessoa da conta deu.
    pub alias: String,
}

impl Person {
    pub fn label(&self) -> &str {
        if self.alias.is_empty() {
            &self.name
        } else {
            &self.alias
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Circle {
    pub friends: Vec<Person>,
    /// Quem pediu amizade.
    pub incoming: Vec<Person>,
    /// A quem a conta pediu.
    pub outgoing: Vec<Person>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Online,
    Away,
    #[default]
    Offline,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Presence {
    pub status: Status,
    /// Jogo aberto, quando a Epic conta qual é.
    pub playing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub sender: String,
    pub text: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    /// Só duas pessoas.
    pub direct: bool,
    pub title: String,
    pub members: Vec<String>,
    pub unread: u64,
    pub last: Option<Message>,
}

/// Os serviços sociais, com a sessão de uma conta.
pub struct Social<'a> {
    pub http: &'a Client,
    pub token: &'a str,
    pub account: &'a str,
    pub base: &'a str,
}

const PERSON: &str = "id displayName externalAuths { type externalDisplayName }";

impl Social<'_> {
    fn prepare(&self, request: RequestBuilder) -> RequestBuilder {
        request
            .bearer_auth(self.token)
            .header("X-Epic-Agent", "epic-social")
            .header("X-EPIC-CORRELATION-ID", Uuid::new_v4().to_string())
    }

    async fn send(&self, request: RequestBuilder) -> Result<Value> {
        let answer = self
            .prepare(request)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context(tr!("não consegui falar com o serviço de amigos"))?;
        let status = answer.status();
        let answer = answer
            .bytes()
            .await
            .context(tr!("não consegui falar com o serviço de amigos"))?;
        if !status.is_success() {
            let body: Value = serde_json::from_slice(&answer).unwrap_or_default();
            let code = body["errorCode"].as_str().unwrap_or_default();
            bail!(tr!(
                "a Epic recusou o pedido ao serviço de amigos (HTTP {}, {code})",
                status.as_u16()
            ));
        }
        if answer.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&answer)
            .context(tr!("o serviço de amigos respondeu num formato inesperado"))
    }

    async fn ask(&self, query: &str, variables: Value) -> Result<Value> {
        let url = format!("{}/overlay-graphql/v1/graphql", self.base);
        let body = json!({ "query": query, "variables": variables });
        let mut answer = self.send(self.http.post(url).json(&body)).await?;
        let data = answer["data"].take();
        ensure!(
            !data.is_null(),
            tr!("a Epic recusou o pedido ao serviço de amigos")
        );
        Ok(data)
    }

    fn chat(&self, path: &str) -> String {
        format!("{}/epic/chat/v1/public/_/{path}", self.base)
    }

    pub async fn circle(&self) -> Result<Circle> {
        let query = format!(
            "query friends {{ Friends {{ summary(displayNames: false) {{ \
             friends {{ alias account {{ {PERSON} }} }} \
             incoming {{ alias account {{ {PERSON} }} }} \
             outgoing {{ alias account {{ {PERSON} }} }} }} }} }}"
        );
        let data = self.ask(&query, json!({})).await?;
        let summary = &data["Friends"]["summary"];
        ensure!(
            summary.is_object(),
            tr!("o serviço de amigos respondeu num formato inesperado")
        );
        let people = |list: &str| -> Vec<Person> {
            let mut people: Vec<Person> = items(&summary[list])
                .filter_map(|entry| {
                    let mut person = person(&entry["account"][0])?;
                    person.alias = text(&entry["alias"]);
                    Some(person)
                })
                .collect();
            people.sort_by_cached_key(|person| person.label().to_lowercase());
            people
        };
        Ok(Circle {
            friends: people("friends"),
            incoming: people("incoming"),
            outgoing: people("outgoing"),
        })
    }

    /// Nomes de contas que não estão entre os amigos, como as de um grupo.
    pub async fn names(&self, ids: &[String]) -> Result<Vec<Person>> {
        let query = format!(
            "query accounts($accountIds: [String!]!) {{ \
             Account {{ accounts(accountIds: $accountIds) {{ {PERSON} }} }} }}"
        );
        let mut found = Vec::new();
        for some in ids.chunks(NAMES) {
            let data = self.ask(&query, json!({ "accountIds": some })).await?;
            found.extend(items(&data["Account"]["accounts"]).filter_map(person));
        }
        Ok(found)
    }

    pub async fn search(&self, name: &str) -> Result<Vec<Person>> {
        let query = format!(
            "query getSearchResultsByTerm($searchTerm: String, $platform: String) {{ \
             ExtendedSearchResult {{ extendedSearch(searchTerm: $searchTerm, platform: $platform) \
             {{ account {{ {PERSON} }} }} }} }}"
        );
        let variables = json!({ "searchTerm": name, "platform": "epic" });
        let data = self.ask(&query, variables).await?;
        let found = &data["ExtendedSearchResult"]["extendedSearch"];
        Ok(items(found)
            .filter_map(|entry| {
                // A conta vem ora solta, ora numa lista.
                let account = &entry["account"];
                person(account.get(0).unwrap_or(account))
            })
            .collect())
    }

    /// Pede amizade ou aceita o pedido que a pessoa fez.
    pub async fn invite(&self, friend: &str) -> Result<()> {
        let query = "mutation inviteFriendRequest($friendId: String!) { \
                     Friends { invite(friendToInvite: $friendId) { success } } }";
        let data = self.ask(query, json!({ "friendId": friend })).await?;
        ensure!(
            data["Friends"]["invite"]["success"] == true,
            tr!("a Epic não aceitou o pedido de amizade")
        );
        Ok(())
    }

    /// Desfaz a amizade, recusa um pedido ou cancela o que a conta fez.
    pub async fn remove(&self, friend: &str) -> Result<()> {
        let query = "mutation deleteFriend($friendId: String!) { \
                     Friends { deleteFriend(friendToDelete: $friendId) { success } } }";
        let data = self.ask(query, json!({ "friendId": friend })).await?;
        ensure!(
            data["Friends"]["deleteFriend"]["success"] == true,
            tr!("a Epic não removeu a amizade")
        );
        Ok(())
    }

    /// Quem está conectado agora. Quem falta está desconectado.
    pub async fn presences(&self) -> Result<HashMap<String, Presence>> {
        let base = if self.base == BASE_URL {
            PRESENCE_URL
        } else {
            self.base
        };
        let url = format!("{base}/presence/api/v1/_/{}/presence", self.account);
        let answer = self
            .send(self.http.get(url).query(&[("circle", "friends")]))
            .await?;
        Ok(items(&answer)
            .flat_map(|circle| items(&circle["presences"]))
            .filter_map(presence)
            .collect())
    }

    /// Conta aos amigos que esta conta está conectada. `connection` vem do `realtime`.
    pub async fn appear(&self, connection: &str, status: Status) -> Result<()> {
        let status = match status {
            Status::Online => "online",
            Status::Away => "away",
            Status::Offline => "offline",
        };
        let url = format!(
            "{PRESENCE_URL}/presence/api/v1/_/{}/presence/{connection}",
            self.account
        );
        let body = json!({ "status": status, "conn": { "props": {} } });
        self.send(self.http.patch(url).json(&body)).await?;
        Ok(())
    }

    /// As conversas mais recentes.
    pub async fn conversations(&self, verifier: &Verifier) -> Result<Vec<Conversation>> {
        let url = self.chat(&format!("users/{}/conversations", self.account));
        let answer = self
            .send(self.http.get(url).query(&[
                ("includeLastMessage", "true"),
                ("sortBy", "lastActivity"),
                ("limit", "20"),
            ]))
            .await?;
        Ok(items(&answer["conversations"])
            .filter_map(|entry| {
                let members: Vec<String> = items(&entry["members"]).map(text).collect();
                let direct = entry["type"] == "dm";
                // Com a conta de alguém apagada não há com quem falar.
                if direct && members.len() != 2 {
                    return None;
                }
                Some(Conversation {
                    id: entry["conversationId"].as_str()?.to_owned(),
                    direct,
                    title: text(&entry["title"]),
                    members,
                    unread: entry["unreadCount"].as_u64().unwrap_or(0),
                    last: message(&entry["lastMessage"], verifier),
                })
            })
            .collect())
    }

    /// Mensagens da mais velha para a mais nova, e se há outras antes delas.
    pub async fn messages(
        &self,
        conversation: &str,
        before: Option<&str>,
        verifier: &Verifier,
    ) -> Result<(Vec<Message>, bool)> {
        let url = self.chat(&format!("conversations/{conversation}/messages"));
        let mut request = self
            .http
            .get(url)
            .query(&[("requestingAccountId", self.account), ("limit", "30")]);
        if let Some(before) = before {
            request = request.query(&[("before", before)]);
        }
        let answer = self.send(request).await?;
        let mut page: Vec<Message> = items(&answer["page"])
            .filter_map(|entry| message(entry, verifier))
            .collect();
        page.reverse();
        Ok((page, answer["hasNextPage"] == true))
    }

    /// Envia e devolve o código da conversa e o da mensagem.
    pub async fn say(
        &self,
        to: Recipient<'_>,
        words: &str,
        signer: &Signer,
    ) -> Result<(String, Message)> {
        let source = Uuid::new_v4().to_string();
        let at = Utc::now();
        let (url, room, query) = match to {
            Recipient::Conversation(id) => (
                self.chat(&format!("conversations/{id}/messages")),
                Some(id),
                vec![("fromAccountId", self.account), ("sourceMsgId", &source)],
            ),
            Recipient::Friend(id) => (
                self.chat(&format!("dm/{}/{id}", self.account)),
                None,
                vec![("sourceMsgId", source.as_str())],
            ),
        };
        let body = signer.sign(&source, self.account, room, words, at)?;
        let answer = self
            .send(self.http.post(url).query(&query).json(&body))
            .await?;
        let id = answer["msgId"]
            .as_str()
            .context(tr!("a Epic não confirmou o envio da mensagem"))?;
        let conversation = answer["conversationId"]
            .as_str()
            .or(room)
            .unwrap_or_default();
        Ok((
            conversation.to_owned(),
            Message {
                id: id.to_owned(),
                sender: self.account.to_owned(),
                text: words.to_owned(),
                at,
            },
        ))
    }

    pub async fn mark_read(&self, conversation: &str, message: &str) -> Result<()> {
        let path = format!("users/{}/conversations/{conversation}", self.account);
        let body = json!({ "msgId": message });
        self.send(self.http.patch(self.chat(&path)).json(&body))
            .await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Recipient<'a> {
    Conversation(&'a str),
    /// A primeira mensagem, que cria a conversa.
    Friend(&'a str),
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn person(account: &Value) -> Option<Person> {
    let id = account["id"].as_str()?.to_owned();
    // Quem só joga em console pode não ter nome na Epic.
    let outside = items(&account["externalAuths"]).find_map(|auth| {
        auth["externalDisplayName"]
            .as_str()
            .filter(|n| !n.is_empty())
    });
    let name = account["displayName"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or(outside)
        .unwrap_or(&id)
        .to_owned();
    Some(Person {
        id,
        name,
        alias: String::new(),
    })
}

/// Também lê o aviso que chega na hora em que muda.
pub(super) fn presence(entry: &Value) -> Option<(String, Presence)> {
    let id = entry["accountId"].as_str()?.to_owned();
    let status = match entry["status"].as_str() {
        Some("online") => Status::Online,
        Some("away" | "xa") => Status::Away,
        _ => Status::Offline,
    };
    let playing = items(&entry["perNs"])
        .filter(|place| place["ns"] != "_")
        .find_map(|place| {
            let props = &place["props"];
            ["EOS_ProductName", "X_NonEOS_ProductName"]
                .iter()
                .find_map(|key| props[*key].as_str())
        })
        .filter(|_| status != Status::Offline)
        .map(str::to_owned);
    Some((id, Presence { status, playing }))
}

/// Lê uma mensagem, se a assinatura confere. Avisos do sistema não são mensagens.
pub(super) fn message(entry: &Value, verifier: &Verifier) -> Option<Message> {
    if entry["type"]
        .as_str()
        .is_some_and(|kind| kind != "social.chat.v1.NEW_MESSAGE")
    {
        return None;
    }
    // No histórico o corpo vem dentro de `message`; no aviso, solto.
    let body = entry["message"]["body"]
        .as_str()
        .or(entry["body"].as_str())?;
    let sender = entry["senderId"].as_str()?;
    let at = entry["createdAt"].as_str()?.parse().ok()?;
    match verifier.open(body, &entry["metadata"], sender) {
        Ok(words) => Some(Message {
            id: entry["msgId"].as_str()?.to_owned(),
            sender: sender.to_owned(),
            text: words,
            at,
        }),
        Err(error) => {
            tracing::debug!("mensagem descartada: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_without_an_epic_name_use_the_console_one() {
        let named = json!({ "id": "a", "displayName": "Ana", "externalAuths": [] });
        assert_eq!(person(&named).unwrap().name, "Ana");
        let console = json!({ "id": "b", "displayName": null,
            "externalAuths": [{ "type": "psn", "externalDisplayName": "Bia" }] });
        assert_eq!(person(&console).unwrap().name, "Bia");
        assert_eq!(person(&json!({ "id": "c" })).unwrap().name, "c");
        assert_eq!(person(&json!({})), None);
    }

    #[test]
    fn presence_tells_the_game_only_while_connected() {
        let entry = |status: &str| {
            json!({ "accountId": "a", "status": status, "perNs": [
                { "ns": "_", "props": {} },
                { "ns": "x", "props": { "EOS_ProductName": "Fortnite" } },
            ] })
        };
        let (id, here) = presence(&entry("online")).unwrap();
        assert_eq!((id.as_str(), here.status), ("a", Status::Online));
        assert_eq!(here.playing.as_deref(), Some("Fortnite"));
        assert_eq!(presence(&entry("xa")).unwrap().1.status, Status::Away);
        // Quem pede para não ser incomodado aparece desconectado, como no oficial.
        assert_eq!(presence(&entry("dnd")).unwrap().1, Presence::default());
    }
}
