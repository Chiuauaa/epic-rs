use std::io::ErrorKind;

use anyhow::{Context, Result, bail};
use epic_rs::i18n::tr;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

pub struct Claim(NamedPipeServer);

/// Cada usuário tem a sua janela.
fn name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\epic-rs-{}", user.replace('\\', "-"))
}

/// `None` se já havia uma janela, que foi chamada.
pub async fn claim() -> Result<Option<Claim>> {
    for _ in 0..20 {
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(name());
        match server {
            Ok(server) => return Ok(Some(Claim(server))),
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error).context(tr!("não consegui reservar a janela")),
        }
        // SAFETY: não recebe ponteiros. Sem isto o Windows só piscaria a barra de
        // tarefas quando a outra tentasse vir para a frente.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        if ClientOptions::new().open(name()).is_ok() {
            return Ok(None);
        }
        // Está atendendo outra chamada, ou fechando.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    bail!(tr!("o epic-rs já está aberto, mas não respondeu"))
}

impl Claim {
    pub async fn listen(self, called: impl Fn()) {
        let mut server = self.0;
        while server.connect().await.is_ok() {
            called();
            // O próximo precisa existir antes de este ser descartado.
            match ServerOptions::new().create(name()) {
                Ok(next) => server = next,
                Err(_) => break,
            }
        }
    }
}

/// O Windows libera o nome quando o programa termina.
pub fn release() {}
