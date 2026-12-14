use std::{
    io::Write,
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use tao::{
    dpi::LogicalSize,
    event::{ElementState, Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    keyboard::Key,
    platform::run_return::EventLoopExtRunReturn,
    window::WindowBuilder,
};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebViewBuilder};

use super::{Target, is_page};

enum Message {
    /// Uma página terminou de carregar.
    Loaded(String),
    /// O texto da página com o código.
    Answer(String),
}

/// O navegador mostra a resposta, que é um JSON, dentro de um `pre`.
const READ: &str = "(document.querySelector('pre') ?? document.body).innerText";

pub fn show(target: &Target, address: &str) -> ExitCode {
    let login = target.done.is_some();
    // Sem nada guardado: cada janela é de uma conta só, sem misturar. A pasta é
    // apagada no fim.
    let Ok(folder) = tempfile::Builder::new().prefix("epic-rs-web-").tempdir() else {
        return fail("não há espaço para os arquivos temporários do navegador");
    };
    let mut events = EventLoopBuilder::<Message>::with_user_event().build();
    let size = if login {
        LogicalSize::new(560.0, 820.0)
    } else {
        LogicalSize::new(1240.0, 800.0)
    };
    let screen = events.primary_monitor().map(|monitor| {
        let area = monitor.size().to_logical::<f64>(monitor.scale_factor());
        (area.width - 40.0, area.height - 100.0)
    });
    let (width, height) = screen.unwrap_or((size.width, size.height));
    let window = WindowBuilder::new()
        .with_title(target.name)
        .with_inner_size(LogicalSize::new(
            size.width.min(width),
            size.height.min(height),
        ))
        .build(&events);
    let window = match window {
        Ok(window) => window,
        Err(error) => return fail(&format!("não consegui abrir uma janela: {error}")),
    };

    let loaded = events.create_proxy();
    let mut context = WebContext::new(Some(folder.path().to_owned()));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_incognito(true)
        .with_url(address)
        .with_navigation_handler(|address| is_page(&address))
        // Google, Xbox e o pagamento abrem outra janela, que precisa continuar
        // ligada a esta.
        .with_new_window_req_handler(|address, _| {
            if is_page(&address) {
                NewWindowResponse::Allow
            } else {
                NewWindowResponse::Deny
            }
        })
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |event, address| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = loaded.send_event(Message::Loaded(address));
            }
        })
        .build(&window);
    let view = match view {
        Ok(view) => view,
        Err(error) => {
            return fail(&format!(
                "falta o navegador do Windows (WebView2). Instale o \"WebView2 Runtime\" pelo site da Microsoft e tente de novo.\n\n{error}"
            ));
        }
    };

    let answer = events.create_proxy();
    let finished = AtomicBool::new(false);
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            Event::WindowEvent {
                event: WindowEvent::KeyboardInput { event, .. },
                ..
            } if event.logical_key == Key::Escape && event.state == ElementState::Pressed => {
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(Message::Loaded(address)) => {
                // O site no título, para a pessoa saber onde está digitando a senha
                // ou o cartão.
                let site = address.split('/').nth(2).unwrap_or_default();
                window.set_title(&format!("{site} — {}", target.name));
                if target.done.is_some_and(|done| address.starts_with(done)) {
                    if target.in_address {
                        let _ = answer.send_event(Message::Answer(address));
                        return;
                    }
                    let answer = answer.clone();
                    let _ = view.evaluate_script_with_callback(READ, move |text| {
                        let _ = answer.send_event(Message::Answer(text));
                    });
                }
            }
            Event::UserEvent(Message::Answer(text)) => {
                // Chega como um texto de JavaScript, entre aspas.
                let page = serde_json::from_str::<String>(&text).unwrap_or(text);
                if std::io::stdout().write_all(page.as_bytes()).is_ok() {
                    finished.store(true, Ordering::Relaxed);
                }
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
    drop(view);
    drop(window);
    // O navegador leva um instante para largar os arquivos dele.
    for _ in 0..30 {
        if std::fs::remove_dir_all(folder.path()).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !login || finished.load(Ordering::Relaxed) {
        ExitCode::SUCCESS
    } else {
        // A pessoa fechou a janela.
        ExitCode::from(2)
    }
}

/// Sem terminal, quem abriu a janela mostra este texto.
fn fail(text: &str) -> ExitCode {
    eprintln!("{text}");
    ExitCode::FAILURE
}
