use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions},
    io::{Read, Result},
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn read_exact_at(file: &File, data: &mut [u8], offset: u64) -> Result<()> {
    file.read_exact_at(data, offset)
}

pub fn write_all_at(file: &File, data: &[u8], offset: u64) -> Result<()> {
    file.write_all_at(data, offset)
}

/// Bytes livres no disco de `dir`.
pub fn free_space(dir: &Path) -> Result<u64> {
    let stat = rustix::fs::statvfs(dir)?;
    Ok(stat.f_bavail * stat.f_frsize)
}

/// Bytes que o arquivo já ocupa; um com buracos ocupa menos que o tamanho dele.
pub fn allocated(data: &Metadata) -> u64 {
    data.blocks() * 512
}

/// Garante no disco tudo o que foi gravado nele.
pub fn flush_disk(dir: &Path) -> Result<()> {
    Ok(rustix::fs::syncfs(File::open(dir)?)?)
}

/// Aqui quem garante é `flush_disk`, de uma vez só.
pub fn flush_file(_: &Path) -> Result<()> {
    Ok(())
}

pub fn make_executable(path: &Path) -> Result<()> {
    fs::set_permissions(path, Permissions::from_mode(0o755))
}

/// Cria a pasta, se preciso, e deixa só o usuário entrar.
pub fn private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))
}

/// Deixa só o usuário ler um arquivo que já existe.
pub fn private_file(path: &Path) -> Result<()> {
    fs::set_permissions(path, Permissions::from_mode(0o600))
}

/// Para criar arquivos que só o usuário lê.
pub fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(0o600);
    options
}

/// Aqui a permissão do arquivo basta.
pub fn seal(secret: Vec<u8>) -> Result<Vec<u8>> {
    Ok(secret)
}

pub fn unseal(sealed: Vec<u8>) -> Result<Vec<u8>> {
    Ok(sealed)
}

pub fn random(bytes: &mut [u8]) -> Result<()> {
    File::open("/dev/urandom")?.read_exact(bytes)
}

/// Pontos de montagem dos discos do usuário.
pub fn disks() -> Result<Vec<PathBuf>> {
    let mounts = fs::read_to_string("/proc/self/mounts")?;
    Ok(mounts
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        // O kernel escreve espaços como \040.
        .map(|path| PathBuf::from(path.replace("\\040", " ")))
        .filter(|path| {
            ["/run/media", "/media", "/mnt"]
                .iter()
                .any(|p| path.starts_with(p))
        })
        .collect())
}

/// Abre uma pasta ou um endereço no programa padrão.
pub fn open(target: &Path) -> Result<()> {
    Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}
