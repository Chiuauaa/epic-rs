//! Saves de várias contas numa pasta só.
//!
//! Sem o Proton, as contas que jogam no mesmo Windows usam a mesma pasta de saves.
//! Aqui anotamos de quem é o que está nela (`dono.json`) e, quando outra conta vai
//! jogar, guardamos os dessa pessoa à parte e trazemos os da outra.
//!
//! Duas regras evitam misturar ou perder progresso:
//! - só é de uma conta o que o epic-rs viu ela deixar ali. Se algo mudou por fora,
//!   pelo launcher oficial por exemplo, o dono passa a ser desconhecido e nada é
//!   enviado sem perguntar;
//! - nada é apagado da pasta antes de haver uma cópia conferida. Se a troca parar
//!   no meio, a próxima tentativa a termina.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Contents, Saves, files_in};
use crate::i18n::tr;
use crate::storage;

/// Os saves de uma conta enquanto outra usa a pasta.
const PARKED: &str = "guardados";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    /// Dono do que está na pasta, se soubermos.
    account: Option<String>,
    /// O que ele deixou lá.
    contents: Contents,
    /// Uma troca começou e não terminou.
    moving: bool,
}

impl Saves {
    /// Trata a pasta como dividida entre as contas, como é no Windows.
    pub fn sharing_folder(mut self) -> Self {
        self.shared = true;
        self
    }

    /// Onde estão agora os saves desta conta.
    pub(super) fn current(&self) -> Result<PathBuf> {
        Ok(if !self.shared || self.holds(&self.record()?) {
            self.folder.clone()
        } else {
            self.parked()
        })
    }

    /// O que está na pasta é desta conta, ou de ninguém que se saiba?
    fn holds(&self, record: &Record) -> bool {
        !record.moving
            && record
                .account
                .as_deref()
                .is_none_or(|id| id == self.account)
    }

    /// Não dá para garantir que os saves sejam desta conta?
    pub(super) fn is_doubtful(&self, local: &Contents) -> Result<bool> {
        let record = self.record()?;
        Ok(self.holds(&record) && (record.account.is_none() || record.contents != *local))
    }

    /// Deixa a pasta com os saves desta conta. Se falhar, o jogo não pode abrir:
    /// gravaria por cima dos de outra. Devolve a cópia do que foi tirado de lá sem
    /// sabermos de quem era.
    pub fn activate(&self) -> Result<Option<PathBuf>> {
        if !self.shared {
            return Ok(None);
        }
        self.switch().context(tr!(
            "não consegui trocar os saves de conta; nada foi perdido"
        ))
    }

    fn switch(&self) -> Result<Option<PathBuf>> {
        let mut record = self.record()?;
        let mut copy = None;
        let live = self.scan_in(&self.folder)?;
        if self.holds(&record) {
            if record.account.is_some() {
                if record.contents != live {
                    record.account = None;
                    self.write(&record)?;
                }
                // Sobra de uma troca que terminou.
                self.retire(&self.account)?;
                return Ok(None);
            }
            if !live.is_empty() {
                return Ok(None);
            }
            // Pasta vazia e sem dono: passa a ser desta conta.
        } else if record.moving {
            // Só pode haver pedaços do que já está guardado; o que não for, fica.
            let known = self.all_parked()?;
            let strange: Contents = live
                .iter()
                .filter(|(path, hash)| !known.iter().any(|saves| saves.get(*path) == Some(*hash)))
                .map(|(path, hash)| (path.clone(), hash.clone()))
                .collect();
            copy = self.copy_away(&self.folder, &strange, &self.account)?;
        } else if let Some(owner) = &record.account {
            self.retire(owner)?;
            if record.contents == live {
                self.park(owner, &live)?;
            } else {
                // Sem saber de quem é, não pode voltar como se fosse dele.
                copy = self.copy_away(&self.folder, &live, owner)?;
            }
        }

        record = Record {
            moving: true,
            ..Record::default()
        };
        self.write(&record)?;
        for path in live.keys() {
            let path = self.folder.join(path);
            fs::remove_file(&path).with_context(|| tr!("não consegui tirar {}", path.display()))?;
        }
        let parked = self.parked();
        // Tudo o que foi guardado volta, mesmo que a regra da loja tenha mudado.
        let mut saved = files_in(&parked, |_| true)?;
        for path in saved.keys() {
            let target = self.folder.join(path);
            let folder = target.parent().context(tr!("caminho sem pasta"))?;
            fs::create_dir_all(folder)?;
            let draft = tempfile::NamedTempFile::new_in(folder)?.into_temp_path();
            fs::copy(parked.join(path), &draft)?;
            storage::rename(&draft, &target)?;
        }
        saved.retain(|path, _| self.rules.accept(path));
        ensure!(
            self.scan_in(&self.folder)? == saved,
            tr!("os saves mudaram durante a troca")
        );
        self.claim(saved)?;
        Ok(copy)
    }

    /// A pasta agora é desta conta, com este conteúdo.
    pub(super) fn claim(&self, contents: Contents) -> Result<()> {
        self.write(&Record {
            account: Some(self.account.clone()),
            contents,
            moving: false,
        })?;
        self.retire(&self.account)
    }

    /// Depois de jogar: o que mudou foi esta conta que mudou.
    pub fn settle(&self) -> Result<()> {
        if !self.shared {
            return Ok(());
        }
        let record = self.record()?;
        if record.moving || record.account.as_ref() != Some(&self.account) {
            return Ok(());
        }
        self.claim(self.scan_in(&self.folder)?)
    }

    /// Se uma baixa ou um envio pôs na pasta os saves desta conta.
    pub(super) fn is_active(&self) -> Result<bool> {
        Ok(self.shared && self.holds(&self.record()?))
    }

    fn parked(&self) -> PathBuf {
        self.prefix.join(PARKED)
    }

    fn parked_of(&self, account: &str) -> PathBuf {
        self.prefix.with_file_name(account).join(PARKED)
    }

    fn park(&self, owner: &str, live: &Contents) -> Result<()> {
        let parked = self.parked_of(owner);
        let draft = parked.with_file_name("guardando");
        remove_dir(&draft)?;
        fs::create_dir_all(&draft)?;
        self.copy_files(&self.folder, live, &draft)?;
        ensure!(
            self.scan_in(&draft)? == *live,
            tr!("a cópia dos saves não ficou igual")
        );
        Ok(storage::rename(&draft, &parked)?)
    }

    /// Cópias guardadas que já não são as atuais da conta. Não são apagadas.
    fn retire(&self, account: &str) -> Result<()> {
        let parked = self.parked_of(account);
        let old = files_in(&parked, |_| true)?;
        let live = files_in(&self.folder, |path| old.contains_key(path))?;
        if old == live {
            return remove_dir(&parked);
        }
        self.copy_away(&parked, &old, account)?;
        remove_dir(&parked)
    }

    fn all_parked(&self) -> Result<Vec<Contents>> {
        let accounts = self.prefix.parent().context(tr!("pasta inválida"))?;
        let mut found = Vec::new();
        for entry in fs::read_dir(accounts)? {
            let parked = entry?.path().join(PARKED);
            if parked.is_dir() {
                found.push(files_in(&parked, |_| true)?);
            }
        }
        Ok(found)
    }

    fn record_path(&self) -> PathBuf {
        self.prefix.with_file_name("dono.json")
    }

    fn record(&self) -> Result<Record> {
        // Ilegível vale como dono desconhecido, o caso mais cauteloso.
        Ok(storage::read_private(&self.record_path())?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default())
    }

    fn write(&self, record: &Record) -> Result<()> {
        storage::write_private(&self.record_path(), record)
    }
}

fn remove_dir(dir: &Path) -> Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| tr!("não consegui apagar {}", dir.display()))
        }
        _ => Ok(()),
    }
}
