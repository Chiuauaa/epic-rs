//! Cliente não oficial da Epic Games Store para Linux e Windows.

// A macro `tr!` usa o nome completo da biblioteca, inclusive aqui dentro.
extern crate self as epic_rs;

pub mod accounts;
pub mod actions;
pub mod api;
pub mod config;
pub mod detect;
pub mod download;
pub mod egl_import;
pub mod gog;
pub mod i18n;
pub mod installed;
pub mod itch;
pub mod launch;
pub mod library;
pub mod manifest;
pub mod pack;
pub mod preferences;
pub mod saves;
mod storage;
pub mod sys;
pub mod theme;
pub mod ui;
