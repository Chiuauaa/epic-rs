//! Integração com o ambiente: bandeja, notificações e início com a sessão.

#[cfg(unix)]
mod linux;
#[cfg(unix)]
pub use linux::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

pub type Action = Box<dyn Fn() + Send + Sync>;
