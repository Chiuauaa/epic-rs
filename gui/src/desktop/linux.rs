use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context, Result};
use epic_rs::i18n::{tr, translate};
use ksni::{Tray, TrayMethods, menu::StandardItem};
use zbus::zvariant::Value;

use super::Action;

const ICON: &str = "epic-rs";

struct Icon {
    open: Action,
    quit: Action,
}

impl Tray for Icon {
    fn id(&self) -> String {
        "epic-rs".into()
    }

    fn title(&self) -> String {
        "epic-rs".into()
    }

    fn icon_name(&self) -> String {
        ICON.into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.open)();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: translate("Abrir").into(),
                activate: Box::new(|tray: &mut Self| (tray.open)()),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: translate("Sair do epic-rs").into(),
                activate: Box::new(|tray: &mut Self| (tray.quit)()),
                ..StandardItem::default()
            }
            .into(),
        ]
    }
}

static TRAY: OnceLock<ksni::Handle<Icon>> = OnceLock::new();

/// Fica na bandeja enquanto o programa estiver aberto. Falha se o ambiente não
/// tiver uma.
pub async fn tray(open: Action, quit: Action) -> Result<()> {
    let icon = Icon { open, quit };
    let handle = icon
        .spawn()
        .await
        .context(tr!("não há uma bandeja neste ambiente"))?;
    // A bandeja some quando o último controle dela é descartado.
    let _ = TRAY.set(handle);
    Ok(())
}

/// Refaz o menu, depois de mudar o idioma.
pub fn refresh_tray() {
    if let Some(tray) = TRAY.get() {
        let tray = tray.clone();
        tokio::spawn(async move { tray.update(|_| ()).await });
    }
}

/// `image` é um arquivo, mostrado no lugar do ícone do programa.
pub async fn notify(title: &str, text: &str, image: Option<&Path>) -> Result<()> {
    let mut hints: HashMap<&str, Value<'_>> = HashMap::from([("desktop-entry", ICON.into())]);
    if let Some(path) = image.and_then(Path::to_str) {
        hints.insert("image-path", format!("file://{path}").into());
    }
    let actions: [&str; 0] = [];
    zbus::Connection::session()
        .await?
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "epic-rs",
                0u32,
                ICON,
                title,
                text,
                &actions[..],
                hints,
                -1i32,
            ),
        )
        .await?;
    Ok(())
}

fn autostart_path() -> Result<PathBuf> {
    let config = epic_rs::config::config_dir()?;
    let base = config
        .parent()
        .context(tr!("pasta de configuração inválida"))?;
    Ok(base.join("autostart/epic-rs.desktop"))
}

pub fn starts_with_session() -> bool {
    autostart_path().is_ok_and(|path| path.exists())
}

pub fn set_start_with_session(on: bool) -> Result<()> {
    let path = autostart_path()?;
    if !on {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }
    let program = match std::env::var_os("APPIMAGE").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => std::env::current_exe()?,
    };
    fs::create_dir_all(path.parent().context(tr!("caminho sem pasta"))?)?;
    fs::write(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=epic-rs\nIcon={ICON}\nExec=\"{}\" --background\n",
            program.display()
        ),
    )?;
    Ok(())
}
