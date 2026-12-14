//! Acha os Protons instalados.

use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proton {
    pub name: String,
    pub path: PathBuf,
}

/// Todos os Protons, com o recomendado em primeiro lugar.
pub fn find(home: &Path) -> Vec<Proton> {
    if cfg!(windows) {
        // O jogo abre direto; uma opção só, para quem escolhe não precisar saber.
        return vec![Proton {
            name: "Windows".into(),
            path: PathBuf::new(),
        }];
    }
    let steam = home.join(".local/share/Steam");
    let mut folders = vec![
        steam.join("compatibilitytools.d"),
        PathBuf::from("/usr/share/steam/compatibilitytools.d"),
        home.join(".config/heroic/tools/proton"),
        home.join(".local/share/com.epicgames.eglv2/compat/runtime"),
        steam.join("steamapps/common"),
    ];
    let libraries = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf"));
    folders.extend(
        library_paths(&libraries.unwrap_or_default())
            .map(|library| library.join("steamapps/common")),
    );
    scan(&folders)
}

fn library_paths(vdf: &str) -> impl Iterator<Item = PathBuf> {
    vdf.lines().filter_map(|line| {
        let value = line.trim().strip_prefix("\"path\"")?.trim();
        Some(value.trim_matches('"').replace("\\\\", "\\").into())
    })
}

pub fn scan(folders: &[PathBuf]) -> Vec<Proton> {
    let mut seen = HashSet::new();
    let mut found: Vec<Proton> = folders
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("proton").is_file())
        .filter_map(|entry| {
            Some(Proton {
                name: entry.file_name().into_string().ok()?,
                path: entry.path().canonicalize().ok()?,
            })
        })
        // A mesma versão pode estar em mais de um disco.
        .filter(|proton| seen.insert(proton.name.clone()))
        .collect();
    found.sort_by_key(|proton| Reverse(rank(&proton.name)));
    found
}

/// O GE traz correções para jogos de fora da Steam; depois, o mais novo.
fn rank(name: &str) -> (bool, Vec<u32>, String) {
    let lower = name.to_lowercase();
    let ge = lower.contains("ge-proton") || lower.contains("proton-ge");
    let numbers = name
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect();
    (ge, numbers, lower)
}
