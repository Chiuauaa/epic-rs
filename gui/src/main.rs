//! Janela do epic-rs.
// Sem isto o Windows abriria um terminal junto.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod big;
mod covers;
mod desktop;
mod gamepad;
mod queue;
mod single;
mod state;

use std::sync::Arc;

use anyhow::{Context, Result};
use epic_rs::i18n::tr;
use epic_rs::{
    accounts::Accounts,
    api::{account::AccountClient, http_client},
    config,
    preferences::Preferences,
};
use slint::ComponentHandle;

use crate::{app::App, covers::Covers};

mod ui {
    #![allow(clippy::all, clippy::pedantic)]
    slint::include_modules!();
}

fn main() -> Result<()> {
    // Um arquivo de preferências estragado é avisado mais adiante.
    let preferences = Preferences::load(&config::config_dir()?).unwrap_or_default();
    preferences.apply_language();
    let runtime = tokio::runtime::Runtime::new()?;
    // Uma janela só: a segunda execução chama a primeira e sai.
    let Some(claim) = runtime.block_on(single::claim())? else {
        return Ok(());
    };
    let _guard = runtime.enter();
    let config_dir = config::config_dir()?;
    let accounts = Accounts::new(AccountClient::for_epic(&config_dir)?, config_dir);
    let covers = Covers::new(http_client()?, &config::cache_dir()?);
    let window = ui::App::new().context(tr!("não consegui criar a janela"))?;
    #[cfg(unix)]
    slint::set_xdg_app_id("epic-rs").context(tr!("não consegui iniciar a interface"))?;
    window.set_has_proton(cfg!(unix));
    app::translate_window();
    let app = App::new(accounts, covers, &window, runtime.handle().clone())?;
    // Com a sessão, só o ícone na bandeja.
    let background = std::env::args().any(|arg| arg == "--background");
    app.start(background);
    let called = Arc::clone(&app);
    runtime.spawn(claim.listen(move || called.bring_back()));
    if !background {
        window.show()?;
    }
    #[cfg(debug_assertions)]
    script::schedule(&window);
    slint::run_event_loop_until_quit()?;
    single::release();
    // Não espera downloads: eles continuam na próxima vez.
    runtime.shutdown_background();
    Ok(())
}

/// Roteiro para conferir a janela durante o desenvolvimento. `EPIC_RS_SCRIPT`
/// traz passos separados por `;`: `wait 5`, `size 1920 1080`, `detect`, `page 2`, `open <código>`,
/// `main <código>`, `repair <código>`, `answer 0`, `close` e `photo <arquivo>`.
#[cfg(debug_assertions)]
mod script {
    use std::time::Duration;

    use slint::{ComponentHandle, Timer};

    pub fn schedule(window: &crate::ui::App) {
        let Ok(script) = std::env::var("EPIC_RS_SCRIPT") else {
            return;
        };
        let mut time = Duration::from_secs(1);
        for step in script.split(';') {
            let (verb, value) = step.trim().split_once(' ').unwrap_or((step.trim(), ""));
            if verb == "wait" {
                time += Duration::from_secs_f64(value.parse().unwrap_or(1.0));
                continue;
            }
            let weak = window.as_weak();
            let (verb, value) = (verb.to_owned(), value.to_owned());
            Timer::single_shot(time, move || {
                let Some(window) = weak.upgrade() else { return };
                let number = value.parse().unwrap_or(0);
                match verb.as_str() {
                    "size" => {
                        let (width, height) = value.split_once(' ').unwrap_or_default();
                        window.window().set_size(slint::PhysicalSize::new(
                            width.parse().unwrap_or(1280),
                            height.parse().unwrap_or(720),
                        ));
                    }
                    "store" => window
                        .global::<crate::ui::Shop>()
                        .invoke_visit(value.into()),
                    "language" => window.invoke_set_language(number),
                    "offer" => {
                        window.global::<crate::ui::Shop>().invoke_open(value.into());
                        window.set_page(6);
                    }
                    "tab" => window.global::<crate::ui::Shop>().invoke_pick_tab(number),
                    "find" => window
                        .global::<crate::ui::Shop>()
                        .invoke_search(value.into()),
                    "sale" => window
                        .global::<crate::ui::Shop>()
                        .invoke_set_on_sale(number == 1),
                    "price" => window.global::<crate::ui::Shop>().invoke_pick_price(number),
                    "order" => window.global::<crate::ui::Shop>().invoke_pick_order(number),
                    "more" => window.global::<crate::ui::Shop>().invoke_more(),
                    "back" => window.global::<crate::ui::Shop>().invoke_back(),
                    "scroll" => window
                        .global::<crate::ui::Shop>()
                        .set_offset(-value.parse().unwrap_or(0.0)),
                    "favorite" => window.invoke_toggle_favorite(value.into()),
                    "group" => window.invoke_pick_group(number),
                    "platform" => window.invoke_pick_platform(number),
                    "account" => window.invoke_pick_account(number),
                    "sort" => window.invoke_pick_sort(number),
                    "collect" => {
                        let (id, name) = value.split_once(' ').unwrap_or_default();
                        window.invoke_toggle_collection(id.into(), name.into());
                    }
                    "autostart" => window.invoke_set_autostart(number == 1),
                    "uninstall" => window.invoke_uninstall(value.into()),
                    "cancel" => window.invoke_cancel_download(value.into()),
                    "login" => window.invoke_login(),
                    "detect" => window.invoke_detect(),
                    "search" => window.invoke_search(value.into(), false),
                    "page" => window.set_page(number),
                    "open" => window.invoke_open(value.into()),
                    "main" => window.invoke_main_action(value.into()),
                    "repair" => window.invoke_repair(value.into()),
                    "answer" => window.invoke_answer(number),
                    "close" => window
                        .window()
                        .dispatch_event(slint::platform::WindowEvent::CloseRequested),
                    "photo" => photo(&window, &value),
                    _ => eprintln!("passo desconhecido: {verb}"),
                }
            });
        }
    }

    fn photo(window: &crate::ui::App, path: &str) {
        match window.window().take_snapshot() {
            Ok(pixels) => {
                let (width, height) = (pixels.width(), pixels.height());
                let color = image::ColorType::Rgba8;
                let _ = image::save_buffer(path, pixels.as_bytes(), width, height, color);
            }
            Err(error) => eprintln!("sem foto: {error}"),
        }
    }
}
