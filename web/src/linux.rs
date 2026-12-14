use std::{cell::Cell, io::Write, process::ExitCode, rc::Rc};

use gtk::prelude::*;
use webkit2gtk::{
    DownloadExt, LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt,
    PolicyDecisionExt, PolicyDecisionType, SettingsExt, URIRequestExt, WebContext, WebContextExt,
    WebResourceExt, WebView, WebViewExt, gio::Cancellable, glib::Propagation,
};

use super::{Target, is_page};

pub fn show(target: &Target, address: &str) -> ExitCode {
    let login = target.done.is_some();
    if gtk::init().is_err() {
        eprintln!("não consegui abrir uma janela");
        return ExitCode::FAILURE;
    }
    // Sem cookies guardados: cada janela é de uma conta só, sem misturar.
    let context = WebContext::new_ephemeral();
    context.connect_download_started(|_, download| download.cancel());
    let view = WebView::with_context(&context);
    if let Some(settings) = WebViewExt::settings(&view) {
        settings.set_javascript_can_open_windows_automatically(true);
    }
    let size = if login { (560, 820) } else { (1240, 800) };
    let window = window_for(&view, size, target.name);
    window.connect_destroy(|_| gtk::main_quit());

    let finished = Rc::new(Cell::new(false));
    if let Some(done) = target.done {
        watch_for_code(&view, &finished, done, target.in_address);
    }
    view.load_uri(address);
    window.show_all();
    gtk::main();
    if !login || finished.get() {
        ExitCode::SUCCESS
    } else {
        // A pessoa fechou a janela.
        ExitCode::from(2)
    }
}

/// Janela com botão de voltar e o site atual no título, para a pessoa saber onde
/// está digitando a senha ou o cartão.
fn window_for(view: &WebView, (width, height): (i32, i32), name: &'static str) -> gtk::Window {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    let screen = gtk::gdk::Display::default()
        .and_then(|display| display.monitor(0))
        .map(|monitor| monitor.workarea());
    let (width, height) = screen.map_or((width, height), |area| {
        (width.min(area.width() - 40), height.min(area.height() - 60))
    });
    window.set_default_size(width, height);
    window.set_position(gtk::WindowPosition::Center);
    let bar = gtk::HeaderBar::new();
    bar.set_show_close_button(true);
    bar.set_title(Some(name));
    let back = gtk::Button::from_icon_name(Some("go-previous-symbolic"), gtk::IconSize::Button);
    back.set_tooltip_text(Some("Voltar"));
    back.set_sensitive(false);
    bar.pack_start(&back);
    window.set_titlebar(Some(&bar));
    window.add(view);

    let page = view.clone();
    back.connect_clicked(move |_| page.go_back());
    view.connect_uri_notify(move |view| {
        let uri = view.uri().unwrap_or_default();
        bar.set_subtitle(uri.split('/').nth(2));
        back.set_sensitive(view.can_go_back());
    });
    // Google, Xbox e o pagamento abrem outra janela.
    view.connect_create(move |parent, _| {
        let view = WebView::with_related_view(parent);
        let window = window_for(&view, (560, 720), name);
        let opened = window.clone();
        view.connect_ready_to_show(move |_| opened.show_all());
        view.connect_close(move |_| window.close());
        Some(view.upcast())
    });
    view.connect_decide_policy(|_, decision, kind| {
        if kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let outside = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(NavigationPolicyDecisionExt::navigation_action)
            .and_then(|action| action.request())
            .and_then(|request| request.uri())
            .is_some_and(|uri| !is_page(&uri));
        if outside {
            decision.ignore();
        }
        outside
    });
    window.connect_key_press_event(|window, event| {
        if event.keyval() == gtk::gdk::keys::constants::Escape {
            window.close();
            return Propagation::Stop;
        }
        Propagation::Proceed
    });
    window
}

fn watch_for_code(view: &WebView, finished: &Rc<Cell<bool>>, done: &'static str, in_address: bool) {
    let finished = Rc::clone(finished);
    view.connect_load_changed(move |view, event| {
        let here = view.uri().unwrap_or_default();
        if event != LoadEvent::Finished || !here.starts_with(done) {
            return;
        }
        if in_address {
            finished.set(std::io::stdout().write_all(here.as_bytes()).is_ok());
            return gtk::main_quit();
        }
        let Some(resource) = view.main_resource() else {
            return;
        };
        let finished = Rc::clone(&finished);
        WebResourceExt::data(&resource, None::<&Cancellable>, move |data| {
            if let Ok(data) = data
                && std::io::stdout().write_all(&data).is_ok()
            {
                finished.set(true);
            }
            gtk::main_quit();
        });
    });
}
