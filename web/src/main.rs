//! Páginas da Epic que só funcionam num navegador: login e loja.
//!
//! - `login`: mostra a página e escreve na saída a resposta final, que tem o código.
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

/// Só esta página traz o código.
const DONE: &str = "https://www.epicgames.com/id/api/redirect?";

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
    if !["login", "store"].contains(&mode.as_str())
        || read.is_err()
        || !address.starts_with("https://")
    {
        eprintln!("uso: epic-rs-web login|store, com o endereço na entrada");
        return ExitCode::FAILURE;
    }
    show(mode == "login", address)
}
