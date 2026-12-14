//! Código que confere um arquivo ou pedaço. A Epic usa SHA-1; a GOG, MD5 e SHA-256.

use md5::Md5;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use super::Sha1Hash;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileHash {
    Sha1(Sha1Hash),
    Md5([u8; 16]),
    Sha256([u8; 32]),
}

impl FileHash {
    /// `bytes` é o conteúdo esperado?
    pub fn matches(&self, bytes: &[u8]) -> bool {
        let mut checker = self.checker();
        checker.update(bytes);
        checker.finish() == *self
    }

    /// Para conferir aos poucos, com o mesmo algoritmo.
    pub fn checker(&self) -> Checker {
        match self {
            Self::Sha1(_) => Checker::Sha1(Sha1::new()),
            Self::Md5(_) => Checker::Md5(Md5::new()),
            Self::Sha256(_) => Checker::Sha256(Sha256::new()),
        }
    }
}

impl AsRef<[u8]> for FileHash {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Sha1(bytes) => bytes,
            Self::Md5(bytes) => bytes,
            Self::Sha256(bytes) => bytes,
        }
    }
}

impl From<Sha1Hash> for FileHash {
    fn from(bytes: Sha1Hash) -> Self {
        Self::Sha1(bytes)
    }
}

pub enum Checker {
    Sha1(Sha1),
    Md5(Md5),
    Sha256(Sha256),
}

impl Checker {
    pub fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha1(hasher) => hasher.update(bytes),
            Self::Md5(hasher) => hasher.update(bytes),
            Self::Sha256(hasher) => hasher.update(bytes),
        }
    }

    pub fn finish(self) -> FileHash {
        match self {
            Self::Sha1(hasher) => FileHash::Sha1(hasher.finalize().into()),
            Self::Md5(hasher) => FileHash::Md5(hasher.finalize().into()),
            Self::Sha256(hasher) => FileHash::Sha256(hasher.finalize().into()),
        }
    }
}
