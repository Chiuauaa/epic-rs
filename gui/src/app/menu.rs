//! As listas do Big Picture: ajustes, contas, downloads e as opções de um jogo. Cada
//! linha diz o que mostra e o que faz, e o resto do programa não precisa saber que
//! veio do controle.

use std::{cell::RefCell, rc::Rc};

use epic_rs::i18n::{tr, translate};
use slint::{ComponentHandle, Global, Model, SharedString};

use super::{App, Arc, State, Window};
use crate::{
    big::Screen,
    ui::{Appearance, BigRow, Friends, Shop as ShopPage},
};

type Act = Rc<dyn Fn(&Arc<App>, &Window)>;
type Pick = Rc<dyn Fn(&Arc<App>, &Window, i32)>;

const ACCENTS: [&str; 9] = [
    "#f2a93b", "#ff8a3d", "#ff5c7a", "#e86bd0", "#b07cff", "#4da3ff", "#2dd4bf", "#3ecf8e",
    "#e6e6e6",
];
const BASES: [&str; 8] = [
    "#0e1014", "#000000", "#0b1220", "#0d1512", "#140f1c", "#1a1210", "#1b1d22", "#f4f5f7",
];
const PANELS: [&str; 8] = [
    "#15181e", "#0a0a0a", "#121c2e", "#14211b", "#1d1628", "#261a16", "#25282f", "#ffffff",
];
const TEXTS: [&str; 5] = ["#f1f2f4", "#ffffff", "#ffe9c7", "#cfe3ff", "#14161a"];

/// Partes dos ajustes, na ordem da tela.
pub const SECTIONS: [&str; 4] = ["Downloads", "Programa", "Aparência", "Contas"];

#[derive(Clone)]
pub enum Deed {
    Nothing,
    Flip(bool, fn(&Window, bool)),
    Choose(Vec<SharedString>, i32, Pick),
    /// Parte do tema e as cores por que passa.
    Color(usize, &'static [&'static str]),
    Do(Act),
}

/// Uma linha da lista, ou um botão.
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub deed: Deed,
    /// O que aparece; `name` e o valor são preenchidos por `row`.
    pub look: BigRow,
}

impl Entry {
    fn new(name: impl Into<String>, deed: Deed) -> Self {
        Self {
            name: name.into(),
            deed,
            look: BigRow {
                enabled: true,
                ..BigRow::default()
            },
        }
    }

    fn about(mut self, text: impl Into<SharedString>) -> Self {
        self.look.about = text.into();
        self
    }

    fn value(mut self, text: impl Into<SharedString>) -> Self {
        self.look.value = text.into();
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.look.enabled = enabled;
        self
    }

    pub fn row(&self) -> BigRow {
        let mut row = self.look.clone();
        row.name = self.name.as_str().into();
        match &self.deed {
            Deed::Flip(on, _) => {
                row.kind = 1;
                row.on = *on;
            }
            Deed::Choose(options, index, _) => {
                row.kind = 2;
                let index = usize::try_from(*index).unwrap_or(0);
                row.value = options.get(index).cloned().unwrap_or_default();
            }
            Deed::Color(..) => row.kind = 3,
            Deed::Nothing | Deed::Do(_) => {}
        }
        row
    }
}

/// Uma pergunta feita pelo próprio Big Picture, que dá para abandonar.
pub struct Picker {
    pub title: String,
    pub options: Vec<SharedString>,
    pub index: usize,
    pub run: Pick,
}

thread_local! {
    pub static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn act(run: impl Fn(&Arc<App>, &Window) + 'static) -> Deed {
    Deed::Do(Rc::new(run))
}

fn choose(
    options: Vec<SharedString>,
    index: i32,
    run: impl Fn(&Arc<App>, &Window, i32) + 'static,
) -> Deed {
    Deed::Choose(options, index, Rc::new(run))
}

fn texts(options: &[&'static str]) -> Vec<SharedString> {
    options.iter().map(|text| translate(text).into()).collect()
}

fn model<T: Clone + 'static>(model: &slint::ModelRc<T>) -> Vec<T> {
    model.iter().collect()
}

fn pick(title: impl Into<String>, options: Vec<SharedString>, index: i32, run: Pick) {
    let index = usize::try_from(index).unwrap_or(0);
    PICKER.set(Some(Picker {
        title: title.into(),
        index: index.min(options.len().saturating_sub(1)),
        options,
        run,
    }));
}

/// Uma lista de ações, aberta por cima da tela.
fn pick_entry(title: impl Into<String>, entries: Vec<Entry>) {
    let entries: Vec<Entry> = entries.into_iter().filter(|e| e.look.enabled).collect();
    let options = entries.iter().map(|entry| {
        let row = entry.row();
        if row.value.is_empty() {
            row.name
        } else {
            format!("{}: {}", row.name, row.value).into()
        }
    });
    let options = options.collect();
    let run = move |app: &Arc<App>, window: &Window, index: i32| {
        let index = usize::try_from(index).unwrap_or(0);
        if let Some(entry) = entries.get(index) {
            app.accept_entry(window, entry);
        }
    };
    pick(title, options, 0, Rc::new(run));
}

impl App {
    pub(super) fn accept_entry(self: &Arc<Self>, window: &Window, entry: &Entry) {
        if !entry.look.enabled {
            return;
        }
        match &entry.deed {
            Deed::Nothing => {}
            Deed::Flip(on, set) => set(window, !on),
            Deed::Choose(options, ..) if options.len() < 2 => {}
            Deed::Choose(options, index, set) => {
                pick(&entry.name, options.clone(), *index, Rc::clone(set));
            }
            Deed::Color(part, palette) => self.turn_color(*part, palette, 1),
            Deed::Do(run) => run(self, window),
        }
    }

    /// Esquerda e direita numa linha. Falso se ela não tem o que mudar.
    pub(super) fn turn_entry(self: &Arc<Self>, window: &Window, entry: &Entry, step: i32) -> bool {
        match &entry.deed {
            Deed::Flip(on, set) => {
                if *on != (step > 0) {
                    set(window, step > 0);
                }
            }
            Deed::Choose(options, index, set) => {
                let last = i32::try_from(options.len()).unwrap_or(1) - 1;
                let next = (index + step).clamp(0, last.max(0));
                if next != *index {
                    set(self, window, next);
                }
            }
            Deed::Color(part, palette) => self.turn_color(*part, palette, step),
            Deed::Nothing | Deed::Do(_) => return false,
        }
        true
    }
}

/// As linhas da lista na tela.
pub(super) fn rows(state: &State, window: &Window) -> Vec<Entry> {
    let nav = &state.couch.nav;
    match nav.screen {
        Screen::Downloads => downloads(window),
        Screen::Achievements => achievements(window),
        Screen::Friends => friends(state, window),
        Screen::Settings => match nav.section {
            0 => download_settings(window),
            1 => program(window),
            2 => appearance(window),
            _ => accounts(window),
        },
        _ => Vec::new(),
    }
}

fn download_settings(window: &Window) -> Vec<Entry> {
    let (from, until) = (window.get_hour_from(), window.get_hour_until());
    let hours: Vec<SharedString> = model(&window.get_hours());
    let mut speeds: Vec<SharedString> = vec![translate("Sem limite").into()];
    speeds.extend([1, 2, 5, 10, 20, 50].map(|speed| SharedString::from(format!("{speed} MB/s"))));
    vec![
        Entry::new(
            translate("Atualizar jogos automaticamente"),
            Deed::Flip(window.get_auto_update(), |window, on| {
                window.invoke_set_auto_update(on);
            }),
        )
        .about(translate(
            "Baixa as versões novas assim que aparecem. Vale para os jogos instalados pelo epic-rs.",
        )),
        Entry::new(
            translate("Pausar enquanto um jogo está aberto"),
            Deed::Flip(window.get_pause_while_playing(), |window, on| {
                window.invoke_set_pause_while_playing(on);
            }),
        )
        .about(translate(
            "Os downloads continuam sozinhos quando você fechar o jogo.",
        )),
        Entry::new(
            translate("Limite de velocidade"),
            choose(speeds, window.get_speed_index(), |_, window, index| {
                window.invoke_set_speed(index);
            }),
        )
        .about(translate("Dividido entre todos os downloads.")),
        Entry::new(
            translate("Baixar a partir de"),
            choose(hours.clone(), from, move |_, window, index| {
                window.invoke_set_hours(index, until);
            }),
        )
        .about(if from == until {
            translate("A qualquer hora. Escolha horas diferentes para limitar.")
        } else {
            translate("Fora dele os downloads esperam.")
        }),
        Entry::new(
            translate("Baixar até"),
            choose(hours, until, move |_, window, index| {
                window.invoke_set_hours(from, index);
            }),
        ),
        Entry::new(
            translate("Jogos baixados ao mesmo tempo"),
            choose(
                ["1", "2", "3"].map(Into::into).to_vec(),
                window.get_parallel_index(),
                |_, window, index| window.invoke_set_parallel(index),
            ),
        )
        .about(translate("Num HD, um por vez costuma terminar antes.")),
    ]
}

fn friends(state: &State, window: &Window) -> Vec<Entry> {
    let page = Friends::get(window);
    let error = page.get_error();
    if !error.is_empty() {
        let retry = act(|_, window| Friends::get(window).invoke_retry());
        return vec![Entry::new(translate("Tentar de novo"), retry).about(error)];
    }
    let mut rows = Vec::new();
    // A lista daqui é a mesma da janela, sem os títulos dos grupos.
    for person in super::friends::people(&state.friends) {
        let (id, name) = (person.id.clone(), person.name.to_string());
        let deed = match person.kind {
            0 | 4 => act(move |app, _| app.show_chat(&id)),
            1 => {
                let title = name.clone();
                act(move |_, _| {
                    let (yes, no) = (id.clone(), id.clone());
                    let accept =
                        act(move |_, window| Friends::get(window).invoke_accept(yes.clone()));
                    let refuse =
                        act(move |_, window| Friends::get(window).invoke_remove(no.clone()));
                    pick_entry(
                        title.clone(),
                        vec![
                            Entry::new(translate("Aceitar"), accept),
                            Entry::new(translate("Recusar"), refuse),
                        ],
                    );
                })
            }
            _ => continue,
        };
        let value = match person.unread {
            0 => String::new(),
            1 => translate("1 mensagem nova").to_owned(),
            count => tr!("{count} mensagens novas"),
        };
        rows.push(Entry::new(name, deed).about(person.line).value(value));
    }
    if page.get_loaded() {
        rows.push(Entry::new(
            translate("Aparecer conectado para os amigos"),
            Deed::Flip(page.get_online(), |window, on| {
                Friends::get(window).invoke_appear_online(on);
            }),
        ));
    }
    rows
}

fn program(window: &Window) -> Vec<Entry> {
    let mut rows = Vec::new();
    let version = window.get_new_version();
    if !version.is_empty() {
        rows.push(
            Entry::new(
                translate("Versão nova do epic-rs"),
                act(|_, window| window.invoke_get_new_version()),
            )
            .about(tr!(
                "A {} já saiu. O botão abre a página para baixar.",
                version
            )),
        );
    }
    rows.push(
        Entry::new(
            translate("Idioma"),
            choose(
                model(&window.get_languages()),
                window.get_language_index(),
                |_, window, index| window.invoke_set_language(index),
            ),
        )
        .about(translate(
            "Vale também para a loja e para os jogos que seguem o idioma do launcher.",
        )),
    );
    if window.get_has_tray() {
        rows.push(
            Entry::new(
                translate("Fechar para a bandeja"),
                Deed::Flip(window.get_close_to_tray(), |window, on| {
                    window.invoke_set_close_to_tray(on);
                }),
            )
            .about(translate(
                "Fechar a janela deixa o epic-rs funcionando, e os downloads continuam.",
            )),
        );
    }
    rows.extend([
        Entry::new(
            translate("Notificações"),
            Deed::Flip(window.get_notifications(), |window, on| {
                window.invoke_set_notifications(on);
            }),
        )
        .about(translate("Avisa quando um download termina ou falha.")),
        Entry::new(
            translate("Iniciar junto com o computador"),
            Deed::Flip(window.get_autostart(), |window, on| {
                window.invoke_set_autostart(on);
            }),
        )
        .about(translate("Abre só o ícone na bandeja.")),
        Entry::new(
            translate("Detectar jogos instalados"),
            act(|_, window| window.invoke_detect()),
        )
        .enabled(!window.get_detecting()),
        Entry::new(
            translate("Atualizar lista"),
            act(|_, window| window.invoke_refresh()),
        )
        .enabled(!window.get_loading()),
    ]);
    rows
}

fn appearance(window: &Window) -> Vec<Entry> {
    let page = Appearance::get(window);
    let color = |name: &'static str, part, palette, value: SharedString, sample| {
        let mut entry = Entry::new(translate(name), Deed::Color(part, palette)).value(value);
        entry.look.sample = sample;
        entry
    };
    let theme = window.global::<crate::ui::Theme>();
    let files = translate("Abre a janela de arquivos do sistema, que pede o mouse.");
    let mut rows = vec![
        Entry::new(
            translate("Tema"),
            choose(
                model(&page.get_themes()),
                page.get_theme_index(),
                |_, window, index| Appearance::get(window).invoke_pick_theme(index),
            ),
        )
        .about(translate(
            "Mudar qualquer item abaixo cria o seu próprio tema.",
        )),
        color(
            "Cor de destaque",
            0,
            &ACCENTS,
            page.get_accent(),
            theme.get_accent(),
        ),
        color("Cor do fundo", 1, &BASES, page.get_base(), theme.get_base()),
        color(
            "Cor dos painéis",
            2,
            &PANELS,
            page.get_panel(),
            theme.get_panel(),
        ),
        color("Cor do texto", 3, &TEXTS, page.get_text(), theme.get_text()),
        Entry::new(
            translate("Cantos"),
            choose(
                texts(&["Retos", "Suaves", "Redondos"]),
                page.get_corners_index(),
                |_, window, index| Appearance::get(window).invoke_set_corners(index),
            ),
        ),
        Entry::new(
            translate("Tamanho das capas"),
            choose(
                texts(&["Pequenas", "Normais", "Grandes", "Enormes"]),
                page.get_covers_index(),
                |_, window, index| Appearance::get(window).invoke_set_covers(index),
            ),
        ),
        Entry::new(
            translate("Escolher a imagem de fundo"),
            act(|_, window| Appearance::get(window).invoke_choose_backdrop()),
        )
        .about(files),
    ];
    if page.get_has_backdrop() {
        rows.push(Entry::new(
            translate("Força da imagem de fundo"),
            choose(
                ["15%", "25%", "40%", "60%"].map(Into::into).to_vec(),
                page.get_strength_index(),
                |_, window, index| Appearance::get(window).invoke_set_strength(index),
            ),
        ));
        rows.push(Entry::new(
            translate("Tirar a imagem de fundo"),
            act(|_, window| Appearance::get(window).invoke_clear_backdrop()),
        ));
    }
    rows.push(
        Entry::new(
            translate("Abrir um tema"),
            act(|_, window| Appearance::get(window).invoke_import_theme()),
        )
        .about(files),
    );
    rows.push(
        Entry::new(
            translate("Salvar o tema"),
            act(|_, window| Appearance::get(window).invoke_export_theme()),
        )
        .about(files),
    );
    rows
}

fn accounts(window: &Window) -> Vec<Entry> {
    let mut rows: Vec<Entry> = model(&window.get_accounts())
        .into_iter()
        .map(|account| {
            let about = account.games.clone();
            let value = if account.is_default {
                translate("Conta padrão")
            } else {
                ""
            };
            let name = account.name.to_string();
            let title = name.clone();
            Entry::new(
                name,
                act(move |_, _| {
                    let (first, second) = (account.id.clone(), account.id.clone());
                    pick_entry(
                        title.clone(),
                        vec![
                            Entry::new(
                                translate("Tornar padrão"),
                                act(move |_, window| window.invoke_make_default(first.clone())),
                            )
                            .enabled(!account.is_default && account.is_epic),
                            Entry::new(
                                translate("Sair da conta"),
                                act(move |_, window| window.invoke_sign_out(second.clone())),
                            ),
                        ],
                    );
                }),
            )
            .about(about)
            .value(value)
        })
        .collect();
    let adding = window.get_adding();
    let about = if adding {
        translate("Esperando você entrar…")
    } else {
        translate("Abre a página de entrada numa janela, que pede teclado e mouse.")
    };
    rows.push(
        Entry::new(
            translate("Entrar com a Epic"),
            act(|_, window| window.invoke_login()),
        )
        .about(about)
        .enabled(!adding),
    );
    rows.push(
        Entry::new(
            translate("Entrar com a GOG"),
            act(|_, window| window.invoke_login_gog()),
        )
        .about(about)
        .enabled(!adding),
    );
    rows
}

fn downloads(window: &Window) -> Vec<Entry> {
    let item = |item: crate::ui::DownloadItem| {
        let (title, detail) = (item.title.to_string(), item.detail.clone());
        let (cover, progress) = (item.cover.clone(), item.progress);
        let heading = title.clone();
        let mut entry = Entry::new(
            title,
            act(move |_, _| {
                let id = item.id.clone();
                let on = |run: fn(&Window, SharedString)| {
                    let id = id.clone();
                    act(move |_, window| run(window, id.clone()))
                };
                let toggle = if item.running {
                    translate("Pausar")
                } else {
                    translate("Continuar")
                };
                pick_entry(
                    heading.clone(),
                    vec![
                        Entry::new(
                            translate("Baixar agora"),
                            on(|window, id| window.invoke_download_now(id)),
                        )
                        .enabled(item.blocked),
                        Entry::new(toggle, on(|window, id| window.invoke_toggle_download(id)))
                            .enabled(!item.waiting && !item.cancelling),
                        Entry::new(
                            translate("Cancelar o download"),
                            on(|window, id| window.invoke_cancel_download(id)),
                        )
                        .enabled(!item.cancelling),
                    ],
                );
            }),
        )
        .about(detail);
        entry.look.has_image = cover.size().width > 0;
        entry.look.image = cover;
        entry.look.has_progress = true;
        entry.look.progress = progress;
        entry
    };
    model(&window.get_downloads())
        .into_iter()
        .map(item)
        .collect()
}

fn achievements(window: &Window) -> Vec<Entry> {
    let item = |item: crate::ui::AchievementItem| {
        let mut entry = Entry::new(item.title.as_str(), Deed::Nothing)
            .about(item.description)
            .value(item.detail)
            .enabled(item.unlocked);
        entry.look.has_image = item.has_icon;
        entry.look.image = item.icon;
        entry
    };
    model(&window.get_achievements())
        .into_iter()
        .map(item)
        .collect()
}

/// Botões da página do jogo aberto.
pub(super) fn game_buttons(window: &Window) -> Vec<Entry> {
    let detail = window.get_detail();
    let id = detail.id.clone();
    let on = |run: fn(&Window, SharedString)| {
        let id = id.clone();
        act(move |_, window| run(window, id.clone()))
    };
    let mut buttons = vec![
        Entry::new(
            detail.button.as_str(),
            on(|window, id| window.invoke_main_action(id)),
        )
        .enabled(detail.button_enabled),
    ];
    if detail.can_cancel {
        buttons.push(Entry::new(
            translate("Cancelar"),
            on(|window, id| window.invoke_cancel_download(id)),
        ));
    }
    buttons.push(Entry::new(
        if detail.favorite {
            translate("Tirar dos favoritos")
        } else {
            translate("Favoritar")
        },
        on(|window, id| window.invoke_toggle_favorite(id)),
    ));
    if window.get_achievements().row_count() > 0 {
        buttons.push(Entry::new(
            translate("Conquistas"),
            act(|app, _| app.state().couch.nav.show_achievements()),
        ));
    }
    buttons.push(Entry::new(
        translate("Opções"),
        act(|_, window| pick_entry(window.get_detail().title, game_options(window))),
    ));
    buttons
}

/// De que loja e de que conta mostrar os jogos.
pub fn pick_origin(window: &Window) {
    let platforms = model(&window.get_platforms());
    let accounts = model(&window.get_account_names());
    let several = accounts.len() > 2;
    pick_entry(
        translate("Mostrar os jogos de"),
        vec![
            Entry::new(
                translate("Plataforma"),
                choose(
                    platforms,
                    window.get_platform_index(),
                    |_, window, index| window.invoke_pick_platform(index),
                ),
            ),
            Entry::new(
                translate("Conta"),
                choose(accounts, window.get_account_index(), |_, window, index| {
                    window.invoke_pick_account(index);
                }),
            )
            .enabled(several),
            Entry::new(translate("Voltar"), Deed::Nothing),
        ],
    );
}

fn game_options(window: &Window) -> Vec<Entry> {
    let detail = window.get_detail();
    let id = detail.id.clone();
    let on = |run: fn(&Window, SharedString)| {
        let id = id.clone();
        act(move |_, window| run(window, id.clone()))
    };
    let ours = detail.installed && !detail.official;
    let (first, second) = (id.clone(), id.clone());
    let owners = model(&window.get_owners());
    let protons = model(&window.get_protons());
    let (several, has_proton) = (owners.len() > 1, protons.len() > 1);
    let addons = model(&window.get_addons());
    vec![
        Entry::new(
            translate("Jogar sem atualizar"),
            on(|window, id| window.invoke_play_anyway(id)),
        )
        .enabled(detail.play_anyway),
        Entry::new(
            translate("Conta"),
            choose(owners, window.get_owner_index(), move |_, window, index| {
                window.invoke_pick_owner(first.clone(), index);
            }),
        )
        .enabled(several),
        Entry::new(
            "Proton",
            choose(
                protons,
                window.get_proton_index(),
                move |_, window, index| window.invoke_pick_proton(second.clone(), index),
            ),
        )
        .enabled(has_proton && window.get_has_proton() && !detail.official),
        Entry::new(
            translate("Conteúdo adicional"),
            act(|_, window| {
                let title = translate("Conteúdo adicional");
                let addons = model(&window.get_addons());
                pick_entry(title, addons.into_iter().map(addon).collect());
            }),
        )
        .enabled(!addons.is_empty()),
        Entry::new(
            translate("Coleções"),
            on(|window, id| window.invoke_choose_collections(id)),
        )
        .enabled(detail.has_collections),
        Entry::new(
            translate("Conferir os saves na nuvem"),
            on(|window, id| window.invoke_check_saves(id)),
        )
        .enabled(detail.installed),
        Entry::new(
            translate("Verificar e reparar"),
            on(|window, id| window.invoke_repair(id)),
        )
        .enabled(ours && detail.can_maintain),
        Entry::new(
            translate("Escolher as partes"),
            on(|window, id| window.invoke_choose_parts(id)),
        )
        .enabled(ours && detail.can_maintain && detail.has_parts),
        Entry::new(
            translate("Instalar os componentes do Windows"),
            on(|window, id| window.invoke_install_components(id)),
        )
        .enabled(ours && detail.can_maintain && detail.has_components),
        Entry::new(
            translate("Abrir a pasta do jogo"),
            on(|window, id| window.invoke_open_folder(id)),
        )
        .enabled(detail.installed),
        Entry::new(
            translate("Desinstalar"),
            on(|window, id| window.invoke_uninstall(id)),
        )
        .enabled(ours && detail.can_maintain),
        Entry::new(translate("Voltar"), Deed::Nothing),
    ]
}

fn addon(item: crate::ui::AddonItem) -> Entry {
    let name = item.title.to_string();
    let title = name.clone();
    let status = item.status.clone();
    Entry::new(
        name,
        act(move |_, _| {
            let id = item.id.clone();
            let on = |run: fn(&Window, SharedString)| {
                let id = id.clone();
                act(move |_, window| run(window, id.clone()))
            };
            pick_entry(
                title.clone(),
                vec![
                    Entry::new(
                        item.button.as_str(),
                        on(|window, id| window.invoke_main_action(id)),
                    )
                    .enabled(!item.button.is_empty() && item.enabled),
                    Entry::new(
                        translate("Cancelar"),
                        on(|window, id| window.invoke_cancel_download(id)),
                    )
                    .enabled(item.can_cancel),
                    Entry::new(
                        translate("Desinstalar"),
                        on(|window, id| window.invoke_uninstall(id)),
                    )
                    .enabled(item.installed),
                    Entry::new(translate("Voltar"), Deed::Nothing),
                ],
            );
        }),
    )
    .value(status)
}

/// Filtros da loja.
pub(super) fn filters(window: &Window) -> Vec<Entry> {
    let page = ShopPage::get(window);
    let filter = |title: &'static str, options: Vec<SharedString>, index: i32, run: Pick| {
        let now = usize::try_from(index).ok().and_then(|i| options.get(i));
        let name = now.map(ToString::to_string).unwrap_or_default();
        let run = move |_: &Arc<App>, _: &Window| {
            pick(title, options.clone(), index, Rc::clone(&run));
        };
        Entry::new(name, act(run))
    };
    let mut filters = vec![
        filter(
            translate("Gênero"),
            model(&page.get_genres()),
            page.get_genre_index(),
            Rc::new(|_, window, index| ShopPage::get(window).invoke_pick_genre(index)),
        ),
        filter(
            translate("Preço"),
            texts(&[
                "Qualquer preço",
                "Até R$ 20",
                "Até R$ 50",
                "Até R$ 100",
                "Até R$ 200",
            ]),
            page.get_price_index(),
            Rc::new(|_, window, index| ShopPage::get(window).invoke_pick_price(index)),
        ),
        filter(
            translate("Ordem"),
            texts(&["Relevância", "Mais novos", "Mais baratos", "Nome"]),
            page.get_order_index(),
            Rc::new(|_, window, index| ShopPage::get(window).invoke_pick_order(index)),
        ),
    ];
    let mut sale = Entry::new(
        translate("Em promoção"),
        act(|_, window| {
            let page = ShopPage::get(window);
            page.invoke_set_on_sale(!page.get_on_sale());
        }),
    );
    sale.look.on = page.get_on_sale();
    filters.push(sale);
    if page.get_filtering() {
        filters.push(Entry::new(
            translate("Limpar"),
            act(|_, window| ShopPage::get(window).invoke_clear()),
        ));
    }
    let accounts = model(&page.get_accounts());
    if accounts.len() > 1 {
        filters.push(filter(
            translate("Comprar e resgatar com"),
            accounts,
            page.get_account_index(),
            Rc::new(|_, window, index| ShopPage::get(window).invoke_pick_account(index)),
        ));
    }
    filters
}

/// Botões da página da oferta.
pub(super) fn offer_buttons(window: &Window) -> Vec<Entry> {
    let page = ShopPage::get(window);
    let offer = page.get_offer();
    let mut buttons = Vec::new();
    if !offer.owned.is_empty() {
        let id = offer.owned.clone();
        buttons.push(Entry::new(
            translate("Ver na biblioteca"),
            act(move |app, _| app.show_owned(&id)),
        ));
    }
    if !offer.page.is_empty() {
        let (busy, address) = (page.get_busy(), offer.page.clone());
        let name = if busy {
            translate("Loja aberta")
        } else {
            offer.button.as_str()
        };
        buttons.push(
            Entry::new(
                name,
                act(move |_, window| ShopPage::get(window).invoke_visit(address.clone())),
            )
            .enabled(!busy),
        );
    }
    let others = model(&page.get_others());
    if !others.is_empty() {
        buttons.push(Entry::new(
            translate("Edições e conteúdo adicional"),
            act(move |_, _| {
                let entries = others.iter().map(|other| {
                    let id = other.id.clone();
                    Entry::new(
                        other.title.as_str(),
                        act(move |app, _| app.other_offer(&id)),
                    )
                    .value(other.price.clone())
                });
                pick_entry(translate("Edições e conteúdo adicional"), entries.collect());
            }),
        ));
    }
    buttons
}
