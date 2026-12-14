use std::{collections::BTreeSet, path::PathBuf};

use anyhow::Result;
use tracing::debug;

use crate::{
    config, detect,
    installed::{Installed, Registry},
    library::GameEntry,
    sys,
    ui::Ui,
};

/// Onde procurar.
pub enum Places {
    /// O registro do launcher oficial e as pastas de jogos já conhecidas. Rápido.
    Known,
    /// Também a pasta pessoal e todos os discos montados.
    Everywhere,
    /// Também esta pasta.
    Folder(PathBuf),
}

/// Acrescenta ao registro os jogos que já estão no disco. Devolve os nomes dos
/// que não estavam lá.
pub async fn run(ui: &impl Ui, library: &[GameEntry], places: Places) -> Result<Vec<String>> {
    let state = config::state_dir()?;
    let registry = Registry::load(&state)?;
    let official = detect::official(&config::data_dir()?);
    let title = |app: &str| {
        let entry = library.iter().find(|entry| entry.app_name == app);
        entry.map(|entry| entry.title.clone())
    };

    let mut roots: BTreeSet<(PathBuf, usize)> = BTreeSet::new();
    roots.insert((
        registry
            .games_dir
            .clone()
            .map_or_else(config::default_games_dir, Ok)?,
        1,
    ));
    let known = registry.games.values().map(|game| &game.path);
    let official_dirs = official.iter().flat_map(|official| &official.dirs);
    roots.extend(
        known
            .chain(official_dirs)
            .filter_map(|path| Some((path.parent()?.to_owned(), 1))),
    );
    match places {
        Places::Known => {}
        Places::Everywhere => {
            roots.insert((config::home()?, 4));
            roots.extend(sys::disks()?.into_iter().map(|disk| (disk, 4)));
        }
        Places::Folder(folder) => {
            roots.insert((std::path::absolute(folder)?, 4));
        }
    }
    let dirs: BTreeSet<PathBuf> = tokio::task::spawn_blocking(move || {
        let scan = |(root, depth): &(PathBuf, usize)| detect::scan(root, *depth);
        roots.iter().flat_map(scan).collect()
    })
    .await?;

    let mut found: Vec<(String, Installed)> = Vec::new();
    if let Some(official) = &official {
        for (app, game) in &official.games {
            // Sem estar em nenhuma conta conectada, ainda vale mostrar pelo código.
            let title = title(app).unwrap_or_else(|| game.title.clone());
            found.push((
                app.clone(),
                Installed {
                    title,
                    ..game.clone()
                },
            ));
        }
    }
    for dir in dirs {
        let taken = official.as_ref().is_some_and(|o| o.dirs.contains(&dir))
            || registry.games.values().any(|game| game.path == dir);
        if taken {
            continue;
        }
        let (app, game, manifest) = match detect::identify(&dir) {
            Ok(identified) => identified,
            Err(error) => {
                debug!("{} ignorada: {error:#}", dir.display());
                continue;
            }
        };
        let Some(title) = title(&app) else {
            // Antes de entrar numa conta, todo jogo é de ninguém.
            if !library.is_empty() {
                warning!(
                    ui,
                    "{} tem um jogo que nenhuma conta conectada possui.",
                    dir.display()
                );
            }
            continue;
        };
        // Duas cópias do mesmo jogo: fica a primeira.
        let elsewhere = registry
            .games
            .get(&app)
            .is_some_and(|old| old.path.is_dir());
        if elsewhere || found.iter().any(|(other, _)| *other == app) {
            continue;
        }
        if let Err(error) = detect::adopt(&dir, &manifest) {
            warning!(ui, "Não consegui assumir {title}: {error:#}");
            continue;
        }
        found.push((app, Installed { title, ..game }));
    }

    let mut new = Vec::new();
    Registry::update(&state, |registry| {
        if let Some(official) = &official {
            // Desinstalado pelo launcher oficial.
            registry
                .games
                .retain(|app, game| !game.official || official.games.contains_key(app));
        }
        for (app, game) in found {
            match registry.games.get(&app) {
                // Instalado pelos dois, em pastas diferentes: fica o nosso.
                Some(old) if game.official && !old.official && old.path != game.path => {}
                old => {
                    if old.is_none() {
                        new.push(game.title.clone());
                    }
                    registry.games.insert(app, game);
                }
            }
        }
    })
    .await?;
    Ok(new)
}
