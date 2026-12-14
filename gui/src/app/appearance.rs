//! Ajustes → Aparência: temas prontos, cores próprias e imagem de fundo.

use epic_rs::{
    i18n::{tr, translate},
    theme::{Color, Theme},
};
use slint::Global;

use super::{App, Arc, PathBuf, State, Window, image, sync};
use crate::{
    covers,
    ui::{Appearance as Page, Theme as Look},
};

const CORNERS: [u8; 3] = [0, 6, 14];
const COVERS: [u8; 4] = [80, 100, 125, 150];
const BACKDROPS: [u8; 4] = [15, 25, 40, 60];
/// A imagem de fundo é guardada neste tamanho e esticada pela placa de vídeo.
const BACKDROP: (u32, u32) = (1920, 1080);

/// Nomes dos temas prontos, na ordem de [`Theme::presets`].
fn names() -> [&'static str; 6] {
    [
        translate("Âmbar"),
        translate("Oceano"),
        translate("Floresta"),
        translate("Violeta"),
        translate("Preto"),
        translate("Claro"),
    ]
}

fn nearest(options: &[u8], value: u8) -> i32 {
    let best = options
        .iter()
        .enumerate()
        .min_by_key(|(_, option)| option.abs_diff(value));
    best.map_or(0, |(index, _)| i32::try_from(index).unwrap_or(0))
}

fn option(options: &[u8], index: i32) -> Option<u8> {
    options.get(usize::try_from(index).ok()?).copied()
}

impl App {
    pub(super) fn connect_appearance(self: &Arc<Self>, window: &Window) {
        let page = Page::get(window);
        macro_rules! on {
            ($event:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = Arc::clone(self);
                page.$event(move |$($arg),*| { $body; });
            }};
        }
        on!(on_pick_theme, |app, index| app.pick_theme(index));
        on!(on_set_color, |app, part, text| {
            match Color::try_from(text.trim().to_owned()) {
                Ok(color) => app.change_theme(|theme| match part {
                    0 => theme.accent = color,
                    1 => theme.base = color,
                    2 => theme.panel = color,
                    _ => theme.text = color,
                }),
                Err(error) => app.toast(&error, true),
            }
        });
        on!(on_set_corners, |app, index| app.change_theme(|theme| {
            theme.corners = option(&CORNERS, index).unwrap_or(theme.corners);
        }));
        on!(on_set_covers, |app, index| app.change_theme(|theme| {
            theme.covers = option(&COVERS, index).unwrap_or(theme.covers);
        }));
        on!(on_set_strength, |app, index| app.change_theme(|theme| {
            theme.backdrop = option(&BACKDROPS, index).unwrap_or(theme.backdrop);
        }));
        on!(on_choose_backdrop, |app| app.choose_backdrop());
        on!(on_clear_backdrop, |app| {
            app.state().backdrop = None;
            app.set_preferences(|preferences| preferences.backdrop = None);
        });
        on!(on_import_theme, |app| app.import_theme());
        on!(on_export_theme, |app| app.export_theme());
        self.load_backdrop();
    }

    /// Depois dos prontos vem o da pessoa, se houver.
    fn pick_theme(self: &Arc<Self>, index: i32) {
        let presets = Theme::presets();
        let index = usize::try_from(index).unwrap_or(0);
        let theme = match presets.get(index) {
            Some(theme) => Some(theme.clone()),
            None => self.state().preferences.own_theme.clone(),
        };
        if let Some(theme) = theme {
            self.set_preferences(move |preferences| preferences.theme = theme);
        }
    }

    /// Mudar um tema pronto cria o da pessoa; os prontos nunca mudam.
    fn change_theme(self: &Arc<Self>, change: impl FnOnce(&mut Theme)) {
        let mut theme = self.state().preferences.theme.clone();
        change(&mut theme);
        theme.name = translate("Meu tema").to_owned();
        if !theme.is_legible() {
            return self.toast(
                translate("Com essa cor o texto sumiria no fundo. Escolha uma mais diferente."),
                true,
            );
        }
        self.keep_theme(theme);
    }

    /// A próxima cor de `palette` em que o texto continua legível. Com o controle não
    /// dá para escrever um código.
    pub(super) fn turn_color(self: &Arc<Self>, part: usize, palette: &[&str], step: i32) {
        let old = self.state().preferences.theme.clone();
        let colors: Vec<Color> = palette
            .iter()
            .filter_map(|text| Color::try_from((*text).to_owned()).ok())
            .collect();
        let count = i32::try_from(colors.len()).unwrap_or(1).max(1);
        let slot = |theme: &mut Theme, color: Color| match part {
            0 => theme.accent = color,
            1 => theme.base = color,
            2 => theme.panel = color,
            _ => theme.text = color,
        };
        let now = colors.iter().position(|color| {
            let mut same = old.clone();
            slot(&mut same, *color);
            same == old
        });
        let now = now.and_then(|index| i32::try_from(index).ok());
        let start = now.unwrap_or(if step > 0 { -1 } else { count });
        for distance in 1..=count {
            let index = (start + step * distance).rem_euclid(count);
            let mut theme = old.clone();
            slot(&mut theme, colors[usize::try_from(index).unwrap_or(0)]);
            if theme != old && theme.is_legible() {
                theme.name = translate("Meu tema").to_owned();
                return self.keep_theme(theme);
            }
        }
    }

    fn keep_theme(self: &Arc<Self>, theme: Theme) {
        self.set_preferences(move |preferences| {
            preferences.own_theme = Some(theme.clone());
            preferences.theme = theme;
        });
    }

    fn import_theme(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title(translate("Abrir um tema"))
                .add_filter("JSON", &["json"]);
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            match Theme::import(file.path()) {
                Ok(theme) => app.keep_theme(theme),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
        });
    }

    fn export_theme(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title(translate("Salvar o tema"))
                .set_file_name("tema-epic-rs.json")
                .add_filter("JSON", &["json"]);
            let Some(file) = dialog.save_file().await else {
                return;
            };
            let theme = app.state().preferences.theme.clone();
            match theme.export(file.path()) {
                Ok(()) => app.toast(&tr!("Tema salvo em {}.", file.path().display()), false),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
        });
    }

    fn choose_backdrop(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title(translate("Escolher a imagem de fundo"))
                .add_filter(translate("Imagens"), &["png", "jpg", "jpeg", "webp"]);
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            let path = file.path().to_owned();
            match app.read_backdrop(path.clone()).await {
                Ok(()) => app.set_preferences(|preferences| preferences.backdrop = Some(path)),
                Err(error) => app.toast(&format!("{error:#}"), true),
            }
        });
    }

    /// Se a imagem sumiu do disco, a janela só fica sem ela.
    fn load_backdrop(self: &Arc<Self>) {
        let Some(path) = self.state().preferences.backdrop.clone() else {
            return;
        };
        let app = Arc::clone(self);
        self.runtime.spawn(async move {
            if app.read_backdrop(path).await.is_ok() {
                app.render();
            }
        });
    }

    async fn read_backdrop(&self, path: PathBuf) -> anyhow::Result<()> {
        let pixels =
            tokio::task::spawn_blocking(move || covers::read(&path, BACKDROP.0, BACKDROP.1))
                .await??;
        self.state().backdrop = Some(pixels);
        Ok(())
    }
}

pub(super) fn paint(state: &State, window: &Window) {
    let theme = &state.preferences.theme;
    let color = |color: Color| slint::Color::from_rgb_u8(color.0, color.1, color.2);
    let look = Look::get(window);
    look.set_base(color(theme.base));
    look.set_panel(color(theme.panel));
    look.set_text(color(theme.text));
    look.set_accent(color(theme.accent));
    look.set_on_accent(color(theme.accent.ink()));
    look.set_corner(f32::from(theme.corners));
    look.set_covers(f32::from(theme.covers) / 100.0);

    let page = Page::get(window);
    let presets = Theme::presets();
    let mut options: Vec<slint::SharedString> = names().map(Into::into).to_vec();
    if state.preferences.own_theme.is_some() {
        options.push(translate("Meu tema").into());
    }
    let index = presets
        .iter()
        .position(|preset| preset == theme)
        .unwrap_or(presets.len());
    sync(page.get_themes(), options, |model| page.set_themes(model));
    page.set_theme_index(i32::try_from(index).unwrap_or(0));
    page.set_accent(String::from(theme.accent).into());
    page.set_base(String::from(theme.base).into());
    page.set_panel(String::from(theme.panel).into());
    page.set_text(String::from(theme.text).into());
    page.set_corners_index(nearest(&CORNERS, theme.corners));
    page.set_covers_index(nearest(&COVERS, theme.covers));
    page.set_strength_index(nearest(&BACKDROPS, theme.backdrop));
    page.set_has_backdrop(state.backdrop.is_some());
    page.set_strength(f32::from(theme.backdrop) / 100.0);
    page.set_backdrop(state.backdrop.as_ref().map(image).unwrap_or_default());
}
