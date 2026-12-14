//! Páginas da Epic que só funcionam num navegador: login e loja.
//!
//! - `login`: mostra a página e escreve na saída a resposta final, que tem o código.
//! - `login-gog`: o mesmo na GOG, onde o código vem no endereço.
//! - `store`: navega pela loja até a janela ser fechada.
//!
//! O endereço chega pela entrada, porque pode conter um código de acesso e os
//! argumentos de um programa são visíveis para os outros.
//!
//! É um programa à parte porque o navegador embutido usa outra biblioteca de
//! janelas e bastante memória, que assim é devolvida quando a janela fecha.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(unix)]
mod linux;
#[cfg(unix)]
use linux::show;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::show;

/// O que abrir e quando parar.
struct Target {
    name: &'static str,
    /// Começo do endereço em que o login termina. Sem ele, é só navegar.
    done: Option<&'static str>,
    /// A resposta é o próprio endereço, e não o conteúdo da página.
    in_address: bool,
}

fn target(mode: &str) -> Option<Target> {
    let (name, done, in_address) = match mode {
        "login" => (
            "Epic Games",
            Some("https://www.epicgames.com/id/api/redirect?"),
            false,
        ),
        "login-gog" => ("GOG", Some("https://embed.gog.com/on_login_success?"), true),
        "store" => ("Epic Games", None, false),
        _ => return None,
    };
    Some(Target {
        name,
        done,
        in_address,
    })
}

/// Só páginas: nada de chamar outros programas a partir do site.
fn is_page(address: &str) -> bool {
    ["https:", "about:", "blob:", "data:"]
        .iter()
        .any(|scheme| address.starts_with(scheme))
}

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let mut address = String::new();
    let read = std::io::stdin().read_line(&mut address);
    let address = address.trim();
    let target = target(&mode).filter(|_| read.is_ok() && address.starts_with("https://"));
    let Some(target) = target else {
        eprintln!("uso: epic-rs-web login|login-gog|store, com o endereço na entrada");
        return ExitCode::FAILURE;
    };
    show(&target, address)
}
