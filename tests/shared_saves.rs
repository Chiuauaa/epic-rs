//! Duas contas na mesma pasta de saves, como no Windows.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use epic_rs::saves::{Rules, Saves};
use tempfile::TempDir;

struct Pc {
    root: TempDir,
}

impl Pc {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("jogo/Saves")).unwrap();
        Self { root }
    }

    fn account(&self, id: &str) -> Saves {
        self.account_with(id, "*.sav")
    }

    fn account_with(&self, id: &str, include: &str) -> Saves {
        let own = self.root.path().join("jogos/App").join(id);
        fs::create_dir_all(&own).unwrap();
        let rules = Rules {
            folder: "{InstallDir}/Saves/".into(),
            include: include.into(),
            exclude: String::new(),
            mac_folder: String::new(),
            max_size_mb: None,
        };
        let game = self.root.path().join("jogo");
        Saves::new(rules, &own, &game, id).unwrap().sharing_folder()
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("jogo/Saves")
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.folder().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn live(&self) -> Vec<(String, String)> {
        read(&self.folder())
    }

    fn own(&self, path: &str) -> PathBuf {
        self.root.path().join("jogos/App").join(path)
    }
}

/// Nome → conteúdo de tudo o que há na pasta.
fn read(dir: &Path) -> Vec<(String, String)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_string_lossy();
                found.insert(name.replace('\\', "/"), fs::read_to_string(&path).unwrap());
            }
        }
    }
    found.into_iter().collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect()
}

#[test]
fn each_account_finds_its_own_saves() {
    let pc = Pc::new();
    let (ana, bia) = (pc.account("ana"), pc.account("bia"));
    assert_eq!(ana.activate().unwrap(), None);
    pc.write("1.sav", "ana 1");
    pc.write("sub/2.sav", "ana 2");
    pc.write("video.cfg", "do computador");
    ana.settle().unwrap();

    assert_eq!(bia.activate().unwrap(), None);
    // O que não é save fica para todos.
    assert_eq!(pc.live(), pairs(&[("video.cfg", "do computador")]));
    pc.write("1.sav", "bia 1");
    bia.settle().unwrap();

    ana.activate().unwrap();
    let hers = pairs(&[
        ("1.sav", "ana 1"),
        ("sub/2.sav", "ana 2"),
        ("video.cfg", "do computador"),
    ]);
    assert_eq!(pc.live(), hers);
    ana.activate().unwrap();
    assert_eq!(pc.live(), hers, "repetir não muda nada");
    ana.settle().unwrap();

    bia.activate().unwrap();
    assert_eq!(
        pc.live(),
        pairs(&[("1.sav", "bia 1"), ("video.cfg", "do computador")])
    );
    assert_eq!(read(&pc.own("ana/guardados")), hers[..2]);
    assert!(read(&pc.own("bia/guardados")).is_empty());
}

#[test]
fn saves_changed_by_others_are_kept_but_belong_to_no_one() {
    let pc = Pc::new();
    let (ana, bia) = (pc.account("ana"), pc.account("bia"));
    // Já havia saves antes do epic-rs: ninguém mexe neles.
    pc.write("1.sav", "antigo");
    ana.activate().unwrap();
    ana.settle().unwrap();
    bia.activate().unwrap();
    assert_eq!(pc.live(), pairs(&[("1.sav", "antigo")]));

    fs::remove_file(pc.folder().join("1.sav")).unwrap();
    ana.activate().unwrap();
    pc.write("1.sav", "ana");
    ana.settle().unwrap();
    pc.write("1.sav", "de fora");
    let copy = bia.activate().unwrap().expect("foi tirado da pasta");
    assert_eq!(read(&copy), pairs(&[("1.sav", "de fora")]));
    assert!(pc.live().is_empty());
    bia.settle().unwrap();
    // Os de fora não voltam como se fossem da Ana; os dela estão na nuvem.
    ana.activate().unwrap();
    assert!(pc.live().is_empty());
}

#[test]
fn an_interrupted_exchange_is_finished_later() {
    let pc = Pc::new();
    let (ana, bia) = (pc.account("ana"), pc.account("bia"));
    bia.activate().unwrap();
    pc.write("1.sav", "bia 1");
    pc.write("3.sav", "bia 3");
    bia.settle().unwrap();
    ana.activate().unwrap();
    pc.write("1.sav", "ana 1");
    pc.write("2.sav", "ana 2");
    ana.settle().unwrap();

    // Uma pasta no lugar do arquivo impede de terminar a troca.
    fs::create_dir_all(pc.folder().join("3.sav/x")).unwrap();
    assert!(bia.activate().is_err());
    fs::remove_dir_all(pc.folder().join("3.sav")).unwrap();
    // Um pedaço da Ana que ainda não tinha saído, e algo de origem desconhecida.
    pc.write("2.sav", "ana 2");
    pc.write("9.sav", "estranho");
    let copy = bia.activate().unwrap().unwrap();
    assert_eq!(read(&copy), pairs(&[("9.sav", "estranho")]));
    assert_eq!(pc.live(), pairs(&[("1.sav", "bia 1"), ("3.sav", "bia 3")]));
    bia.settle().unwrap();
    ana.activate().unwrap();
    assert_eq!(pc.live(), pairs(&[("1.sav", "ana 1"), ("2.sav", "ana 2")]));
}

#[test]
fn a_new_rule_does_not_lose_what_was_put_away() {
    let pc = Pc::new();
    let ana = pc.account_with("ana", "");
    ana.activate().unwrap();
    pc.write("1.sav", "ana 1");
    pc.write("mapa.dat", "ana mapa");
    ana.settle().unwrap();
    pc.account_with("bia", "").activate().unwrap();
    assert!(pc.live().is_empty());
    pc.account("ana").activate().unwrap();
    let all = pairs(&[("1.sav", "ana 1"), ("mapa.dat", "ana mapa")]);
    assert_eq!(pc.live(), all);
}
