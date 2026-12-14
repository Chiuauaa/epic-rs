//! Encontra jogos da Epic que já estão no disco.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::i18n::tr;
use crate::{
    download::install::{self, installed_manifest, is_mixed},
    installed::Installed,
    manifest::Manifest,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    installation_id: String,
    #[serde(default)]
    complete: bool,
    dir: Option<PathBuf>,
    artifact_id: Option<String>,
    #[serde(default)]
    version: String,
    #[serde(default)]
    launch_command: String,
    #[serde(default)]
    launch_executable: String,
    #[serde(default)]
    sidecar: Sidecar,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sidecar {
    deployment_id: Option<String>,
}

#[derive(Debug, Default)]
pub struct Official {
    /// Prontos para jogar: código → instalação.
    pub games: BTreeMap<String, Installed>,
    /// Todas as pastas dele, até as que ainda estão baixando.
    pub dirs: BTreeSet<PathBuf>,
}

/// O que o launcher oficial instalou. `None` se não houver registro, que é
/// diferente de um registro vazio.
pub fn official(data_dir: &Path) -> Option<Official> {
    if cfg!(windows) {
        official_items(data_dir)
    } else {
        official_journal(data_dir)
    }
}

/// Um arquivo `.item` do launcher oficial para Windows.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    app_name: String,
    install_location: PathBuf,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    app_version_string: String,
    #[serde(default)]
    launch_executable: String,
    #[serde(default)]
    launch_command: String,
    #[serde(default, rename = "bIsIncompleteInstall")]
    incomplete: bool,
    /// Nos complementos, o jogo deles.
    #[serde(default)]
    main_game_app_name: String,
}

/// No Windows há um arquivo por instalação.
pub fn official_items(data_dir: &Path) -> Option<Official> {
    let items = data_dir.join("Epic/EpicGamesLauncher/Data/Manifests");
    let mut official = Official::default();
    for entry in fs::read_dir(items).ok()?.flatten() {
        if entry.path().extension().is_none_or(|kind| kind != "item") {
            continue;
        }
        let bytes = fs::read(entry.path()).ok();
        let Some(item) = bytes.and_then(|bytes| serde_json::from_slice::<Item>(&bytes).ok()) else {
            continue;
        };
        let path = item.install_location;
        let addon = !item.main_game_app_name.is_empty() && item.main_game_app_name != item.app_name;
        official.dirs.insert(path.clone());
        if addon || item.incomplete || !path.join(".egstore").is_dir() {
            continue;
        }
        let game = Installed {
            title: if item.display_name.is_empty() {
                item.app_name.clone()
            } else {
                item.display_name
            },
            version: item.app_version_string,
            path,
            launch_exe: item.launch_executable,
            launch_command: item.launch_command,
            complete: true,
            official: true,
            deployment_id: None,
            addon_of: None,
        };
        official.games.insert(item.app_name, game);
    }
    Some(official)
}

/// No Linux ele mantém um diário.
pub fn official_journal(data_dir: &Path) -> Option<Official> {
    let text = fs::read_to_string(data_dir.join("com.epicgames.eglv2/installations.jsonl")).ok()?;
    // É um diário: vale a última linha de cada instalação. A última pode estar
    // pela metade, se o launcher estiver gravando agora.
    let latest: BTreeMap<String, Record> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Record>(line).ok())
        .map(|record| (record.installation_id.clone(), record))
        .collect();
    let mut official = Official::default();
    for record in latest.into_values() {
        let (Some(app), Some(path)) = (record.artifact_id, record.dir) else {
            continue;
        };
        official.dirs.insert(path.clone());
        if record.complete && path.join(".egstore").is_dir() {
            let game = Installed {
                title: app.clone(),
                version: record.version,
                path,
                launch_exe: record.launch_executable,
                launch_command: record.launch_command,
                complete: true,
                official: true,
                deployment_id: record.sidecar.deployment_id,
                addon_of: None,
            };
            official.games.insert(app, game);
        }
    }
    Some(official)
}

/// Pastas, até `depth` níveis abaixo de `root`, com a marca de um jogo da Epic.
pub fn scan(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![(root.to_owned(), depth)];
    while let Some((dir, depth)) = pending.pop() {
        if dir.join(".egstore").is_dir() || installed_manifest(&dir).is_ok_and(|m| m.is_some()) {
            found.push(dir);
            continue;
        }
        if depth == 0 {
            continue;
        }
        // Pastas sem permissão ou que sumiram não interessam.
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let hidden =
                name.to_string_lossy().starts_with('.') || (cfg!(windows) && is_system(&name));
            // `file_type` não segue atalhos, o que evita voltas sem fim.
            if !hidden && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push((entry.path(), depth - 1));
            }
        }
    }
    found.sort();
    found
}

/// Pastas do Windows com muita coisa e nenhum jogo.
fn is_system(name: &OsStr) -> bool {
    ["$Recycle.Bin", "System Volume Information", "Windows"]
        .iter()
        .any(|system| name.eq_ignore_ascii_case(system))
}

/// Identifica o jogo de uma pasta sem alterar nada. Devolve também o manifest.
pub fn identify(dir: &Path) -> Result<(String, Installed, Vec<u8>)> {
    ensure!(!is_mixed(dir), tr!("uma atualização parou no meio"));
    let bytes = match installed_manifest(dir)? {
        Some(bytes) => bytes,
        None => newest_manifest(&dir.join(".egstore"))?,
    };
    let manifest = Manifest::parse(&bytes)?;
    let game = Installed {
        title: manifest.app_name.clone(),
        version: manifest.build_version.clone(),
        path: dir.to_owned(),
        launch_exe: manifest.launch_exe.clone(),
        launch_command: manifest.launch_command.clone(),
        complete: true,
        official: false,
        deployment_id: None,
        addon_of: None,
    };
    crate::launch::executable(&game).context(tr!("falta o programa do jogo"))?;
    Ok((manifest.app_name, game, bytes))
}

/// Passa a cuidar de um jogo encontrado, guardando o manifest dele.
pub fn adopt(dir: &Path, manifest: &[u8]) -> Result<()> {
    if installed_manifest(dir)?.is_none() {
        install::save_manifest(dir, manifest)?;
    }
    Ok(())
}

fn newest_manifest(dir: &Path) -> Result<Vec<u8>> {
    let newest = fs::read_dir(dir)?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "manifest"))
        .max_by_key(|entry| entry.metadata().and_then(|data| data.modified()).ok())
        .context(tr!("a pasta não diz qual é o jogo"))?;
    Ok(fs::read(newest.path())?)
}
