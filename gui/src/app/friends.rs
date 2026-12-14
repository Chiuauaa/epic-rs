//! Amigos e conversas. Uma conta por vez, com uma conexão aberta por onde a Epic
//! avisa o que muda.

use std::{cmp::Reverse, collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use chrono::{Local, Utc};
use epic_rs::{
    api::{
        http_client,
        realtime::{self, Event},
        signature::{self, Signer, Verifier},
        social::{
            self, Circle, Conversation, Message, Person, Presence, Recipient, Social, Status,
        },
    },
    i18n::{tr, translate},
};
use slint::Global;
use tokio::task::AbortHandle;

use super::{App, State, Window, is_epic, sync};
use crate::{
    big::Screen,
    state::matches,
    ui::{Friends as Page, MessageItem, PersonItem},
};

/// Espera antes de tentar de novo quando a conexão cai.
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_mins(5);
/// Página dos amigos na janela.
const PAGE: i32 = 7;

/// A conversa aberta na tela.
#[derive(Default)]
pub struct Chat {
    /// Com quem, numa conversa de duas pessoas.
    friend: Option<String>,
    /// Falta até a primeira mensagem.
    conversation: Option<String>,
    messages: Vec<Message>,
    /// Há mensagens mais antigas.
    more: bool,
    loading: bool,
    sending: bool,
}

#[derive(Default)]
pub struct Friends {
    /// De quem são os amigos aqui.
    account: Option<String>,
    /// Escolha da pessoa; sem ela, a conta padrão.
    picked: Option<String>,
    circle: Circle,
    presences: HashMap<String, Presence>,
    conversations: Vec<Conversation>,
    /// Nomes de quem aparece em grupos e não é amigo.
    names: HashMap<String, String>,
    loaded: bool,
    error: Option<String>,
    query: String,
    found: Option<Vec<Person>>,
    searching: bool,
    pub chat: Option<Chat>,
    /// Conexão atual, usada para aparecer conectado.
    connection: Option<String>,
    listener: Option<AbortHandle>,
    verifier: Option<Arc<Verifier>>,
    signer: Option<Arc<Signer>>,
}

impl Friends {
    fn name(&self, id: &str) -> String {
        let people = self.circle.friends.iter().chain(&self.circle.incoming);
        people
            .chain(&self.circle.outgoing)
            .find(|person| person.id == id)
            .map(|person| person.label().to_owned())
            .or_else(|| self.names.get(id).cloned())
            .unwrap_or_else(|| translate("Alguém").to_owned())
    }

    /// Conversa de duas pessoas com este amigo.
    fn direct(&self, friend: &str) -> Option<&Conversation> {
        self.conversations
            .iter()
            .find(|talk| talk.direct && talk.members.iter().any(|id| id == friend))
    }

    fn title(&self, talk: &Conversation) -> String {
        if !talk.title.is_empty() {
            return talk.title.clone();
        }
        let others = talk.members.iter();
        let others = others.filter(|id| Some(*id) != self.account.as_ref());
        let names: Vec<String> = others.map(|id| self.name(id)).collect();
        if names.is_empty() {
            translate("Conversa").to_owned()
        } else {
            names.join(", ")
        }
    }

    pub fn unread(&self) -> u64 {
        self.conversations.iter().map(|talk| talk.unread).sum()
    }

    /// Guarda uma mensagem que chegou. Devolve falso se já era conhecida.
    fn receive(&mut self, conversation: &str, message: &Message) -> bool {
        let mut fresh = true;
        if let Some(talk) = self.conversations.iter_mut().find(|t| t.id == conversation) {
            fresh = talk.last.as_ref().is_none_or(|last| last.id != message.id);
            talk.last = Some(message.clone());
        }
        if let Some(chat) = &mut self.chat
            && chat.conversation.as_deref() == Some(conversation)
        {
            if chat.messages.iter().any(|known| known.id == message.id) {
                return false;
            }
            chat.messages.push(message.clone());
        }
        fresh
    }

    /// Ordem da lista: quem escreveu, quem está conectado, e o nome.
    fn friends(&self) -> Vec<&Person> {
        let mut friends: Vec<&Person> = self
            .circle
            .friends
            .iter()
            .filter(|person| {
                matches(&person.name, &self.query) || matches(&person.alias, &self.query)
            })
            .collect();
        friends.sort_by_cached_key(|person| {
            let unread = self.direct(&person.id).map_or(0, |talk| talk.unread);
            let presence = self.presences.get(&person.id);
            (
                Reverse(unread > 0),
                presence.map(|presence| presence.status).unwrap_or_default(),
                person.label().to_lowercase(),
            )
        });
        friends
    }
}

impl State {
    /// Conta cujos amigos aparecem. As das outras lojas não têm este serviço.
    fn friends_account(&self) -> Option<String> {
        let mut epic = self.accounts.iter().filter(|(id, _)| is_epic(id));
        let has = |wanted: &Option<String>| {
            let wanted = wanted.as_ref()?;
            let mut accounts = self.accounts.iter();
            accounts
                .any(|(id, _)| id == wanted && is_epic(id))
                .then(|| wanted.clone())
        };
        has(&self.friends.picked)
            .or_else(|| has(&self.default_account))
            .or_else(|| epic.next().map(|(id, _)| id.clone()))
    }
}

/// Acesso aos serviços com a sessão de uma conta.
struct Session {
    http: reqwest::Client,
    token: String,
    account: String,
}

impl Session {
    fn social(&self) -> Social<'_> {
        Social {
            http: &self.http,
            token: &self.token,
            account: &self.account,
            base: social::BASE_URL,
        }
    }
}

impl App {
    pub(super) fn connect_friends(self: &Arc<Self>, window: &Window) {
        let page = Page::get(window);
        macro_rules! on {
            ($event:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = Arc::clone(self);
                page.$event(move |$($arg),*| { $body; });
            }};
        }
        on!(on_select, |app, id| app.open_chat(&id));
        on!(on_accept, |app, id| app.change_friend(&id, true));
        on!(on_remove, |app, id| app.change_friend(&id, false));
        on!(on_say, |app, text| app.say(&text));
        on!(on_older, |app| app.older_messages());
        on!(on_leave, |app| {
            app.state().friends.chat = None;
            app.render();
        });
        on!(on_shown, |app| app.render());
        on!(on_look_up, |app| app.look_up());
        on!(on_filter, |app, text| {
            {
                let friends = &mut app.state().friends;
                friends.query = text.into();
                friends.found = None;
            }
            app.render();
        });
        on!(on_pick_account, |app, index| {
            {
                let mut state = app.state();
                let epic = state.accounts.iter().filter(|(id, _)| is_epic(id));
                let index = usize::try_from(index).unwrap_or(0);
                let id = epic.map(|(id, _)| id.clone()).nth(index);
                state.friends.picked = id;
            }
            app.start_friends();
        });
        on!(on_appear_online, |app, on| app.appear_online(on));
        on!(on_retry, |app| {
            if let Some(listener) = app.state().friends.listener.take() {
                listener.abort();
            }
            app.start_friends();
        });
    }

    /// Liga a conexão da conta certa. Sem nada a mudar, não faz nada.
    pub(super) fn start_friends(self: &Arc<Self>) {
        {
            let mut state = self.state();
            let account = state.friends_account();
            let friends = &mut state.friends;
            if friends.account == account && friends.listener.is_some() {
                return;
            }
            if let Some(listener) = friends.listener.take() {
                listener.abort();
            }
            if friends.account == account {
                // Só a conexão recomeça.
                friends.error = None;
                friends.connection = None;
            } else {
                *friends = Friends {
                    picked: friends.picked.take(),
                    account: account.clone(),
                    ..Friends::default()
                };
            }
            if let Some(account) = account {
                let app = Arc::clone(self);
                let task = self
                    .runtime
                    .spawn(async move { app.stay_connected(&account).await });
                friends.listener = Some(task.abort_handle());
            }
        }
        self.render();
    }

    async fn session(&self, account: &str) -> Result<Session> {
        let token = self.accounts.access_token(account).await?.access_token;
        Ok(Session {
            http: http_client()?,
            token,
            account: account.to_owned(),
        })
    }

    async fn stay_connected(self: &Arc<Self>, account: &str) {
        let mut wait = FIRST_WAIT;
        loop {
            let error = match self.listen_to_friends(account, &mut wait).await {
                Ok(()) => return,
                Err(error) => error,
            };
            {
                let friends = &mut self.state().friends;
                friends.connection = None;
                // Com a lista já na tela, uma queda passageira não é assunto.
                if !friends.loaded {
                    friends.error = Some(super::friendly(&format!("{error:#}")));
                }
            }
            tracing::debug!("amigos: {error:#}");
            self.render();
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(LONGEST_WAIT);
        }
    }

    async fn listen_to_friends(self: &Arc<Self>, account: &str, wait: &mut Duration) -> Result<()> {
        let session = self.session(account).await?;
        let verifier =
            Arc::new(Verifier::fetch(&session.http, &session.token, signature::BASE_URL).await?);
        self.state().friends.verifier = Some(Arc::clone(&verifier));
        self.load_friends(&session).await?;
        let mut on_event = |event| {
            if matches!(event, Event::Connected(_)) {
                *wait = FIRST_WAIT;
            }
            self.friend_event(account, event);
        };
        realtime::listen(&session.token, account, &verifier, &mut on_event).await
    }

    async fn load_friends(self: &Arc<Self>, session: &Session) -> Result<()> {
        let social = session.social();
        let circle = social.circle().await?;
        {
            let friends = &mut self.state().friends;
            friends.circle = circle;
            friends.loaded = true;
            friends.error = None;
        }
        self.render();
        // Nem toda sessão pode ver quem está conectado; a lista vale sem isso.
        match social.presences().await {
            Ok(presences) => self.state().friends.presences = presences,
            Err(error) => tracing::debug!("presença: {error:#}"),
        }
        self.load_conversations(session).await?;
        self.render();
        Ok(())
    }

    async fn load_conversations(self: &Arc<Self>, session: &Session) -> Result<()> {
        let verifier = self.state().friends.verifier.clone();
        let verifier = verifier.context(tr!("a conexão com os amigos caiu"))?;
        let social = session.social();
        let conversations = social.conversations(&verifier).await?;
        let unknown: Vec<String> = {
            let friends = &mut self.state().friends;
            friends.conversations = conversations;
            let circle = &friends.circle;
            let known = |id: &String| {
                let people = circle.friends.iter().chain(&circle.incoming);
                let mut people = people.chain(&circle.outgoing);
                id == &session.account
                    || friends.names.contains_key(id)
                    || people.any(|person| person.id == *id)
            };
            let members = friends.conversations.iter().flat_map(|talk| &talk.members);
            let mut unknown: Vec<String> = members.filter(|id| !known(id)).cloned().collect();
            unknown.sort();
            unknown.dedup();
            unknown
        };
        if !unknown.is_empty() {
            let people = social.names(&unknown).await?;
            let people = people.into_iter().map(|person| (person.id, person.name));
            self.state().friends.names.extend(people);
        }
        self.render();
        Ok(())
    }

    fn friend_event(self: &Arc<Self>, account: &str, event: Event) {
        match event {
            Event::Connected(connection) => {
                let mut state = self.state();
                state.friends.connection = Some(connection);
                if state.preferences.appear_online {
                    drop(state);
                    self.publish(Status::Online);
                }
            }
            Event::Presence(id, presence) => {
                self.state().friends.presences.insert(id, presence);
            }
            Event::Friends => self.reload_friends(account, true),
            Event::Conversations => self.reload_friends(account, false),
            Event::Message {
                conversation,
                message,
            } => self.message_arrived(account, &conversation, &message),
        }
        self.render();
    }

    fn reload_friends(self: &Arc<Self>, account: &str, everything: bool) {
        let app = Arc::clone(self);
        let account = account.to_owned();
        self.runtime.spawn(async move {
            let result = async {
                let session = app.session(&account).await?;
                if everything {
                    app.load_friends(&session).await
                } else {
                    app.load_conversations(&session).await
                }
            };
            if let Err(error) = result.await {
                tracing::debug!("amigos: {error:#}");
            }
        });
    }

    fn message_arrived(self: &Arc<Self>, account: &str, conversation: &str, message: &Message) {
        let looking = self.looking_at(conversation);
        let sender = {
            let friends = &mut self.state().friends;
            if !friends.receive(conversation, message) || message.sender == account {
                return;
            }
            let talk = friends
                .conversations
                .iter_mut()
                .find(|talk| talk.id == conversation);
            match talk {
                Some(talk) if !looking => talk.unread += 1,
                _ => {}
            }
            friends.name(&message.sender)
        };
        if looking {
            return self.mark_read(conversation, &message.id);
        }
        if self
            .state()
            .friends
            .conversations
            .iter()
            .all(|talk| talk.id != conversation)
        {
            self.reload_friends(account, false);
        }
        self.notify(&sender, &message.text, None);
        if self.window_visible() {
            self.toast(&format!("{sender}: {}", shortened(&message.text)), false);
        }
    }

    /// A conversa está aberta na frente da pessoa?
    fn looking_at(&self, conversation: &str) -> bool {
        let state = self.state();
        let chat = state.friends.chat.as_ref();
        let open = chat.is_some_and(|chat| chat.conversation.as_deref() == Some(conversation));
        let shown = if state.couch.open {
            state.couch.nav.screen == Screen::Chat
        } else {
            state.friends_shown
        };
        open && shown && !state.hidden && state.playing.is_empty()
    }

    fn mark_read(self: &Arc<Self>, conversation: &str, message: &str) {
        let account = {
            let friends = &mut self.state().friends;
            if let Some(talk) = friends
                .conversations
                .iter_mut()
                .find(|t| t.id == conversation)
            {
                talk.unread = 0;
            }
            friends.account.clone()
        };
        let Some(account) = account else { return };
        let (conversation, message) = (conversation.to_owned(), message.to_owned());
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = async {
                let session = app.session(&account).await?;
                session.social().mark_read(&conversation, &message).await
            };
            // Se falhar, a mensagem só continua marcada como nova.
            if let Err(error) = result.await {
                tracing::debug!("lida: {error:#}");
            }
        });
    }

    /// `id` é de um amigo ou, num grupo, da conversa.
    pub(super) fn open_chat(self: &Arc<Self>, id: &str) {
        let conversation = {
            let friends = &mut self.state().friends;
            let is_friend = friends.circle.friends.iter().any(|person| person.id == id);
            let conversation = if is_friend {
                friends.direct(id).map(|talk| talk.id.clone())
            } else {
                Some(id.to_owned())
            };
            friends.chat = Some(Chat {
                friend: is_friend.then(|| id.to_owned()),
                loading: conversation.is_some(),
                conversation: conversation.clone(),
                ..Chat::default()
            });
            conversation
        };
        if conversation.is_some() {
            self.load_messages(None);
        }
        self.render();
    }

    fn older_messages(self: &Arc<Self>) {
        let before = {
            let friends = &mut self.state().friends;
            let Some(chat) = friends.chat.as_mut().filter(|c| c.more && !c.loading) else {
                return;
            };
            chat.loading = true;
            chat.messages.first().map(|message| message.id.clone())
        };
        self.load_messages(before);
        self.render();
    }

    fn load_messages(self: &Arc<Self>, before: Option<String>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let (account, conversation, verifier) = {
                let friends = &app.state().friends;
                let chat = friends.chat.as_ref();
                (
                    friends.account.clone(),
                    chat.and_then(|chat| chat.conversation.clone()),
                    friends.verifier.clone(),
                )
            };
            let (Some(account), Some(conversation)) = (account, conversation) else {
                return;
            };
            let result = async {
                let verifier = verifier.context(tr!("a conexão com os amigos caiu"))?;
                let session = app.session(&account).await?;
                session
                    .social()
                    .messages(&conversation, before.as_deref(), &verifier)
                    .await
            };
            let result = result.await;
            let newest = {
                let friends = &mut app.state().friends;
                let Some(chat) = friends.chat.as_mut() else {
                    return;
                };
                // A pessoa já abriu outra.
                if chat.conversation.as_ref() != Some(&conversation) {
                    return;
                }
                chat.loading = false;
                match result {
                    Ok((mut page, more)) => {
                        page.retain(|message| chat.messages.iter().all(|m| m.id != message.id));
                        page.append(&mut chat.messages);
                        chat.messages = page;
                        chat.more = more;
                    }
                    Err(error) => {
                        let app = Arc::clone(&app);
                        app.runtime.clone().spawn(async move {
                            app.toast(&format!("{error:#}"), true);
                        });
                        return;
                    }
                }
                let newest = chat.messages.last().map(|message| message.id.clone());
                let mut talks = friends.conversations.iter();
                newest.filter(|_| talks.any(|talk| talk.id == conversation && talk.unread > 0))
            };
            if let Some(newest) = newest {
                app.mark_read(&conversation, &newest);
            }
            app.render();
        });
    }

    pub(super) fn say(self: &Arc<Self>, text: &str) {
        let text = text.trim().to_owned();
        let (account, friend, conversation) = {
            let friends = &mut self.state().friends;
            let account = friends.account.clone();
            let Some(chat) = friends.chat.as_mut() else {
                return;
            };
            if text.is_empty() || chat.sending {
                return;
            }
            chat.sending = true;
            (account, chat.friend.clone(), chat.conversation.clone())
        };
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = async {
                let account = account.context(tr!("a conexão com os amigos caiu"))?;
                let session = app.session(&account).await?;
                let signer = app.signer(&session).await?;
                let to = match (&conversation, &friend) {
                    (Some(id), _) => Recipient::Conversation(id),
                    (None, Some(id)) => Recipient::Friend(id),
                    (None, None) => anyhow::bail!(tr!("a conversa não existe mais")),
                };
                let (id, message) = session.social().say(to, &text, &signer).await?;
                let is_new = {
                    let friends = &mut app.state().friends;
                    if let Some(chat) = friends.chat.as_mut()
                        && chat.friend == friend
                        && chat.conversation == conversation
                    {
                        chat.conversation = Some(id.clone());
                    }
                    friends.receive(&id, &message);
                    friends.conversations.iter().all(|talk| talk.id != id)
                };
                if is_new {
                    app.load_conversations(&session).await?;
                }
                anyhow::Ok(())
            };
            let result = result.await;
            if let Some(chat) = &mut app.state().friends.chat {
                chat.sending = false;
            }
            match result {
                // O texto só sai do campo depois que a mensagem foi.
                Ok(()) => {
                    let _ = app.window.upgrade_in_event_loop(|window| {
                        Page::get(&window).set_draft("".into());
                    });
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    async fn signer(&self, session: &Session) -> Result<Arc<Signer>> {
        if let Some(signer) = self.state().friends.signer.clone() {
            return Ok(signer);
        }
        let signer = Signer::register(&session.http, &session.token, signature::BASE_URL).await?;
        let signer = Arc::new(signer);
        let friends = &mut self.state().friends;
        // A chave é da conta: se ela mudou enquanto isso, não guarda.
        if friends.account.as_ref() == Some(&session.account) {
            friends.signer = Some(Arc::clone(&signer));
        }
        Ok(signer)
    }

    fn look_up(self: &Arc<Self>) {
        let (account, query) = {
            let friends = &mut self.state().friends;
            let query = friends.query.trim().to_owned();
            if query.chars().count() < 3 || friends.searching {
                return;
            }
            friends.searching = true;
            (friends.account.clone(), query)
        };
        self.render();
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = async {
                let account = account.context(tr!("a conexão com os amigos caiu"))?;
                app.session(&account).await?.social().search(&query).await
            };
            let result = result.await;
            app.state().friends.searching = false;
            match result {
                Ok(found) => {
                    let friends = &mut app.state().friends;
                    if friends.query.trim() == query {
                        friends.found = Some(found);
                    }
                }
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
            app.render();
        });
    }

    /// Pede ou aceita a amizade, ou a desfaz, recusa e cancela.
    fn change_friend(self: &Arc<Self>, id: &str, add: bool) {
        let app = Arc::clone(self);
        let id = id.to_owned();
        self.runtime.spawn(async move {
            let (account, name, is_friend, asked) = {
                let friends = &app.state().friends;
                let circle = &friends.circle;
                let found = friends.found.iter().flatten();
                let name = found
                    .clone()
                    .find(|person| person.id == id)
                    .map_or_else(|| friends.name(&id), |person| person.name.clone());
                let has = |list: &[Person]| list.iter().any(|person| person.id == id);
                (
                    friends.account.clone(),
                    name,
                    has(&circle.friends),
                    has(&circle.incoming),
                )
            };
            let Some(account) = account else { return };
            if is_friend && !add {
                let answer = app.ask(epic_rs::ui::Question {
                    title: tr!("Desfazer a amizade com {name}?"),
                    options: vec![
                        translate("Desfazer a amizade").into(),
                        translate("Cancelar").into(),
                    ],
                    suggested: 1,
                    can_assume: false,
                });
                if !matches!(answer.await, Ok(0)) {
                    return;
                }
            }
            let result = async {
                let session = app.session(&account).await?;
                let social = session.social();
                if add {
                    social.invite(&id).await?;
                } else {
                    social.remove(&id).await?;
                }
                let chat = &mut app.state().friends.chat;
                if !add
                    && chat
                        .as_ref()
                        .is_some_and(|c| c.friend.as_ref() == Some(&id))
                {
                    *chat = None;
                }
                app.reload_friends(&account, true);
                anyhow::Ok(())
            };
            match result.await {
                Ok(()) if add && asked => {
                    app.toast(&tr!("Agora você e {name} são amigos."), false);
                }
                Ok(()) if add => app.toast(&tr!("Pedido enviado a {name}."), false),
                Ok(()) => app.render(),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
        });
    }

    pub(super) fn appear_online(self: &Arc<Self>, on: bool) {
        self.set_preferences(move |preferences| preferences.appear_online = on);
        self.publish(if on { Status::Online } else { Status::Offline });
    }

    fn publish(self: &Arc<Self>, status: Status) {
        let (account, connection) = {
            let friends = &self.state().friends;
            (friends.account.clone(), friends.connection.clone())
        };
        let (Some(account), Some(connection)) = (account, connection) else {
            return;
        };
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = async {
                let session = app.session(&account).await?;
                session.social().appear(&connection, status).await
            };
            if let Err(error) = result.await {
                app.toast(
                    &tr!("Não mudei como você aparece para os amigos: {error:#}"),
                    true,
                );
            }
        });
    }
}

fn shortened(text: &str) -> String {
    let mut short: String = text.chars().take(120).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

fn status_text(presence: Option<&Presence>) -> String {
    match presence {
        Some(Presence {
            playing: Some(game),
            ..
        }) => tr!("Jogando {game}"),
        Some(Presence {
            status: Status::Online,
            ..
        }) => translate("Conectado").to_owned(),
        Some(Presence {
            status: Status::Away,
            ..
        }) => translate("Ausente").to_owned(),
        _ => translate("Desconectado").to_owned(),
    }
}

fn item(id: &str, name: &str, line: impl Into<slint::SharedString>, kind: i32) -> PersonItem {
    let initial = name.chars().next().map(char::to_uppercase);
    PersonItem {
        id: id.into(),
        name: name.into(),
        initial: initial.map(String::from_iter).unwrap_or_default().into(),
        line: line.into(),
        kind,
        status: 2,
        unread: 0,
    }
}

/// Tipos: 0 amigo, 1 pediu amizade, 2 pedido enviado, 3 achado na busca, 4 conversa
/// com outras pessoas, 5 título.
pub(super) fn people(friends: &Friends) -> Vec<PersonItem> {
    let mut list = Vec::new();
    let mut section = |title: &str, items: Vec<PersonItem>| {
        if !items.is_empty() {
            list.push(item("", title, "", 5));
            list.extend(items);
        }
    };
    let simple = |people: &[Person], line: &str, kind: i32| -> Vec<PersonItem> {
        let people = people.iter();
        let people = people.filter(|person| matches(person.label(), &friends.query));
        people
            .map(|person| item(&person.id, person.label(), line, kind))
            .collect()
    };
    if let Some(found) = &friends.found {
        let circle = &friends.circle;
        let known = |id: &str| {
            let people = circle.friends.iter().chain(&circle.outgoing);
            let mut people = people.chain(&circle.incoming);
            people.any(|person| person.id == id) || friends.account.as_deref() == Some(id)
        };
        let found = found.iter().filter(|person| !known(&person.id));
        let found = found.map(|person| item(&person.id, &person.name, "", 3));
        section(translate("NA EPIC"), found.collect());
    }
    section(
        translate("PEDIDOS DE AMIZADE"),
        simple(&friends.circle.incoming, translate("Quer ser seu amigo"), 1),
    );
    let is_friend = |id: &String| friends.circle.friends.iter().any(|person| person.id == *id);
    let others = friends.conversations.iter();
    let others = others.filter(|talk| !(talk.direct && talk.members.iter().any(is_friend)));
    let others = others.map(|talk| {
        let last = talk.last.as_ref().map(|message| shortened(&message.text));
        PersonItem {
            unread: i32::try_from(talk.unread).unwrap_or(0),
            ..item(&talk.id, &friends.title(talk), last.unwrap_or_default(), 4)
        }
    });
    let others = others.filter(|item| matches(&item.name, &friends.query));
    section(translate("OUTRAS CONVERSAS"), others.collect());
    let list_of_friends = friends.friends().into_iter().map(|person| {
        let presence = friends.presences.get(&person.id);
        let talk = friends.direct(&person.id);
        PersonItem {
            status: match presence.map(|presence| presence.status) {
                Some(Status::Online) => 0,
                Some(Status::Away) => 1,
                _ => 2,
            },
            unread: talk.map_or(0, |talk| i32::try_from(talk.unread).unwrap_or(0)),
            ..item(&person.id, person.label(), status_text(presence), 0)
        }
    });
    section(translate("AMIGOS"), list_of_friends.collect());
    section(
        translate("PEDIDOS ENVIADOS"),
        simple(
            &friends.circle.outgoing,
            translate("Esperando a resposta"),
            2,
        ),
    );
    list
}

fn message_item(friends: &Friends, chat: &Chat, index: usize) -> MessageItem {
    let message = &chat.messages[index];
    let at = message.at.with_timezone(&Local);
    let day = at.date_naive();
    let before = index.checked_sub(1).map(|i| &chat.messages[i]);
    let new_day = before.is_none_or(|b| b.at.with_timezone(&Local).date_naive() != day);
    let today = Utc::now().with_timezone(&Local).date_naive();
    let mine = Some(&message.sender) == friends.account.as_ref();
    let same = !new_day && before.is_some_and(|before| before.sender == message.sender);
    MessageItem {
        id: message.id.as_str().into(),
        text: message.text.as_str().into(),
        time: at.format("%H:%M").to_string().into(),
        mine,
        // Entre duas pessoas já se sabe quem é.
        who: if mine || same || chat.friend.is_some() {
            "".into()
        } else {
            friends.name(&message.sender).into()
        },
        day: match (today - day).num_days() {
            _ if !new_day => "".into(),
            0 => translate("Hoje").into(),
            1 => translate("Ontem").into(),
            _ => day.format("%d/%m/%Y").to_string().into(),
        },
    }
}

pub(super) fn paint(state: &State, window: &Window) {
    let page = Page::get(window);
    let friends = &state.friends;
    let epic = state.accounts.iter().filter(|(id, _)| is_epic(id));
    let index = epic
        .clone()
        .position(|(id, _)| Some(id) == friends.account.as_ref());
    page.set_account_index(i32::try_from(index.unwrap_or(0)).unwrap_or(0));
    let names = epic.map(|(_, name)| name.into()).collect();
    sync(page.get_accounts(), names, |model| page.set_accounts(model));
    sync(page.get_people(), people(friends), |model| {
        page.set_people(model);
    });
    page.set_unread(i32::try_from(friends.unread()).unwrap_or(0));
    page.set_requests(i32::try_from(friends.circle.incoming.len()).unwrap_or(0));
    page.set_loaded(friends.loaded);
    page.set_error(friends.error.as_deref().unwrap_or_default().into());
    page.set_can_look_up(friends.query.trim().chars().count() >= 3 && friends.found.is_none());
    page.set_searching(friends.searching);
    page.set_online(state.preferences.appear_online);

    let Some(chat) = &friends.chat else {
        page.set_chatting(false);
        page.set_selected("".into());
        return;
    };
    let talk = chat.conversation.as_ref();
    let talk = talk.and_then(|id| friends.conversations.iter().find(|talk| talk.id == *id));
    let (title, line) = match &chat.friend {
        Some(id) => (friends.name(id), status_text(friends.presences.get(id))),
        None => (
            talk.map(|talk| friends.title(talk)).unwrap_or_default(),
            talk.map(|talk| tr!("{} pessoas", talk.members.len()))
                .unwrap_or_default(),
        ),
    };
    page.set_chatting(true);
    let selected = chat.friend.as_ref().or(chat.conversation.as_ref());
    page.set_selected(selected.map(String::as_str).unwrap_or_default().into());
    page.set_with_friend(chat.friend.is_some());
    page.set_title(title.into());
    page.set_line(line.into());
    page.set_loading(chat.loading);
    page.set_sending(chat.sending);
    page.set_has_more(chat.more);
    let messages = (0..chat.messages.len()).map(|index| message_item(friends, chat, index));
    sync(page.get_messages(), messages.collect(), |model| {
        page.set_messages(model);
    });
    let last = chat.messages.last().map(|message| message.id.as_str());
    page.set_last(last.unwrap_or_default().into());
}

impl App {
    /// Anota se a janela mostra os amigos. O que chegou enquanto a conversa estava
    /// escondida passa a lido quando ela volta.
    pub(super) fn note_page(self: &Arc<Self>, window: &Window) {
        self.state().friends_shown = window.get_page() == PAGE;
        let unread = {
            let friends = &self.state().friends;
            let chat = friends.chat.as_ref();
            chat.and_then(|chat| {
                let id = chat.conversation.as_ref()?;
                let last = chat.messages.last()?;
                let talk = friends.conversations.iter().find(|talk| talk.id == *id)?;
                (talk.unread > 0).then(|| (id.clone(), last.id.clone()))
            })
        };
        if let Some((conversation, message)) = unread
            && self.looking_at(&conversation)
        {
            self.mark_read(&conversation, &message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, name: &str) -> Person {
        Person {
            id: id.into(),
            name: name.into(),
            alias: String::new(),
        }
    }

    fn message(id: &str, sender: &str) -> Message {
        Message {
            id: id.into(),
            sender: sender.into(),
            text: "oi".into(),
            at: Utc::now(),
        }
    }

    fn sample() -> Friends {
        Friends {
            account: Some("eu".into()),
            circle: Circle {
                friends: vec![person("a", "Ana"), person("b", "Bia"), person("c", "Caio")],
                incoming: vec![person("d", "Duda")],
                outgoing: Vec::new(),
            },
            presences: HashMap::from([(
                "c".into(),
                Presence {
                    status: Status::Online,
                    playing: None,
                },
            )]),
            conversations: vec![Conversation {
                id: "t".into(),
                direct: true,
                title: String::new(),
                members: vec!["eu".into(), "b".into()],
                unread: 2,
                last: None,
            }],
            ..Friends::default()
        }
    }

    #[test]
    fn who_wrote_comes_first_and_then_who_is_online() {
        let friends = sample();
        let names = |friends: &Friends| -> Vec<String> {
            let people = people(friends).into_iter();
            people.map(|item| item.name.to_string()).collect()
        };
        assert_eq!(
            names(&friends),
            ["PEDIDOS DE AMIZADE", "Duda", "AMIGOS", "Bia", "Caio", "Ana"]
        );
        let filtered = Friends {
            query: "cai".into(),
            ..sample()
        };
        assert_eq!(names(&filtered), ["AMIGOS", "Caio"]);
    }

    #[test]
    fn the_same_message_is_shown_once() {
        let mut friends = sample();
        friends.chat = Some(Chat {
            friend: Some("b".into()),
            conversation: Some("t".into()),
            ..Chat::default()
        });
        // A resposta do envio e o aviso da conexão trazem a mesma mensagem.
        assert!(friends.receive("t", &message("1", "eu")));
        assert!(!friends.receive("t", &message("1", "eu")));
        assert!(friends.receive("t", &message("2", "b")));
        assert_eq!(friends.chat.as_ref().unwrap().messages.len(), 2);
        assert_eq!(friends.unread(), 2);
    }
}
