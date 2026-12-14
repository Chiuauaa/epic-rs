use std::{collections::BTreeSet, fs, io::Write, path::Path, sync::Mutex, time::Duration};

use anyhow::Result;
use epic_rs::{
    download::{
        chunk,
        install::{
            Options, Place, Problem, Progress, Source, chosen_tags, discard, disk_paths,
            folder_name, install, is_mixed, uninstall, update_size, verify,
        },
    },
    manifest::{Chunk, ChunkPart, FileEntry, Guid, Manifest, sha1},
};
use flate2::{Compression, write::ZlibEncoder};
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{path, path_regex},
};

const OFFLINE: &str = "http://127.0.0.1:1";

fn content(number: u32) -> Vec<u8> {
    (0..1000u32)
        .map(|i| (i * (number + 3) % 251) as u8)
        .collect()
}

fn chunk_info(number: u32) -> Chunk {
    Chunk {
        guid: Guid([number, 2, 3, 4]),
        rolling_hash: u64::from(number),
        hash: Some(sha1(&content(number)).into()),
        group: 7,
        window_size: 1000,
        file_size: 500,
    }
}

fn chunk_bytes(number: u32) -> Vec<u8> {
    let data = content(number);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&data).unwrap();
    let stored = encoder.finish().unwrap();
    let mut out = Vec::new();
    for value in [0xB1FE_3AA2, 2, 62, stored.len() as u32, number, 2, 3, 4] {
        out.extend(u32::to_le_bytes(value));
    }
    out.extend(u64::from(number).to_le_bytes());
    out.push(1);
    out.extend(sha1(&data));
    out.push(2);
    out.extend(stored);
    out
}

fn file(path: &str, parts: &[(u32, u32, u32)]) -> (FileEntry, Vec<u8>) {
    let mut data = Vec::new();
    for &(number, offset, size) in parts {
        data.extend(&content(number)[offset as usize..(offset + size) as usize]);
    }
    let entry = FileEntry {
        path: path.into(),
        symlink_target: String::new(),
        hash: sha1(&data).into(),
        executable: path.ends_with(".sh"),
        install_tags: Vec::new(),
        parts: parts
            .iter()
            .map(|&(number, offset, size)| ChunkPart {
                guid: Guid([number, 2, 3, 4]),
                offset,
                size,
            })
            .collect(),
    };
    (entry, data)
}

/// Jogo em que o chunk 1 entra em dois arquivos e o 3 aparece duas vezes em um.
fn game() -> (Manifest, Vec<(String, Vec<u8>)>) {
    let files = [
        file("Dados/a.pak", &[(0, 0, 1000), (1, 0, 600)]),
        file("Dados/b.pak", &[(1, 600, 400), (2, 0, 1000)]),
        file("jogar.sh", &[(3, 0, 10), (3, 500, 10)]),
        file("vazio", &[]),
    ];
    let mut manifest = Manifest {
        version: 17,
        chunks: (0..4).map(chunk_info).collect(),
        ..Manifest::default()
    };
    let mut expected = Vec::new();
    for (entry, data) in files {
        expected.push((entry.path.clone(), data));
        manifest.files.push(entry);
    }
    (manifest, expected)
}

fn url(number: u32) -> String {
    format!("/{}", chunk::path(17, &chunk_info(number)).unwrap())
}

async fn serve(server: &MockServer, number: u32, times: u64) {
    Mock::given(path(url(number)))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(chunk_bytes(number)))
        .expect(times)
        .mount(server)
        .await;
}

/// Grava o manifest no formato binário, sem compressão.
fn encode(manifest: &Manifest) -> Vec<u8> {
    fn number(out: &mut Vec<u8>, value: u32) {
        out.extend(value.to_le_bytes());
    }
    fn text(out: &mut Vec<u8>, value: &str) {
        if value.is_empty() {
            return number(out, 0);
        }
        number(out, value.len() as u32 + 1);
        out.extend(value.as_bytes());
        out.push(0);
    }
    fn section(out: &mut Vec<u8>, content: &[u8]) {
        number(out, content.len() as u32 + 4);
        out.extend(content);
    }
    fn guid(out: &mut Vec<u8>, guid: Guid) {
        guid.0.into_iter().for_each(|part| number(out, part));
    }

    let mut meta = vec![0; 10];
    for value in ["App", &manifest.build_version, "", ""] {
        text(&mut meta, value);
    }
    meta.extend([0; 16]);

    let mut chunks = vec![0];
    let list = &manifest.chunks;
    number(&mut chunks, list.len() as u32);
    list.iter().for_each(|c| guid(&mut chunks, c.guid));
    list.iter()
        .for_each(|c| chunks.extend(c.rolling_hash.to_le_bytes()));
    list.iter()
        .for_each(|c| chunks.extend(c.hash.unwrap().as_ref()));
    list.iter().for_each(|c| chunks.push(c.group));
    list.iter().for_each(|c| number(&mut chunks, c.window_size));
    list.iter()
        .for_each(|c| chunks.extend(c.file_size.to_le_bytes()));

    let mut files = vec![0];
    let list = &manifest.files;
    number(&mut files, list.len() as u32);
    list.iter().for_each(|f| text(&mut files, &f.path));
    list.iter().for_each(|_| text(&mut files, ""));
    list.iter().for_each(|f| files.extend(f.hash.as_ref()));
    list.iter()
        .for_each(|f| files.push(u8::from(f.executable) << 2));
    list.iter().for_each(|_| number(&mut files, 0));
    for file in list {
        number(&mut files, file.parts.len() as u32);
        for part in &file.parts {
            let mut content = Vec::new();
            guid(&mut content, part.guid);
            number(&mut content, part.offset);
            number(&mut content, part.size);
            section(&mut files, &content);
        }
    }

    let mut body = Vec::new();
    for content in [meta, chunks, files] {
        section(&mut body, &content);
    }
    let mut out = Vec::new();
    for value in [0x44BE_C00C, 41, body.len() as u32, body.len() as u32] {
        number(&mut out, value);
    }
    out.extend(sha1(&body));
    out.push(0);
    number(&mut out, manifest.version);
    out.extend(body);
    out
}

async fn run(manifest: &Manifest, servers: &[String], dir: &Path) -> Result<Vec<Progress>> {
    run_damaged(manifest, servers, dir, &[]).await
}

async fn run_damaged(
    manifest: &Manifest,
    servers: &[String],
    dir: &Path,
    damaged: &[&str],
) -> Result<Vec<Progress>> {
    let options = Options {
        damaged: damaged.iter().map(Into::into).collect(),
        ..quick()
    };
    run_with(manifest, servers, dir, &options).await
}

fn quick() -> Options {
    Options {
        jobs: 3,
        retry_delay: Duration::from_millis(1),
        ..Options::default()
    }
}

async fn run_with(
    manifest: &Manifest,
    servers: &[String],
    dir: &Path,
    options: &Options,
) -> Result<Vec<Progress>> {
    let log = Mutex::new(Vec::new());
    install(
        Source {
            http: &reqwest::Client::new(),
            servers,
            addon_servers: &[],
            manifest,
            manifest_bytes: &encode(manifest),
        },
        dir,
        options,
        &|progress| log.lock().unwrap().push(progress),
    )
    .await?;
    Ok(log.into_inner().unwrap())
}

fn check(dir: &Path, expected: &[(String, Vec<u8>)]) {
    for (path, data) in expected {
        assert!(fs::read(dir.join(path)).unwrap() == *data, "{path}");
    }
    assert!(!dir.join(".epic-rs/parcial").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn installs_and_does_not_download_again() {
    let server = MockServer::start().await;
    for number in 0..4 {
        serve(&server, number, 1).await;
    }
    let (manifest, expected) = game();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let log = run(&manifest, &[server.uri()], &dir).await.unwrap();
    assert_eq!(log.first().unwrap().done, 0);
    assert_eq!(
        *log.last().unwrap(),
        Progress {
            done: 2000,
            total: 2000
        }
    );
    check(&dir, &expected);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let data = fs::metadata(dir.join("jogar.sh")).unwrap();
        assert_eq!(data.permissions().mode() & 0o111, 0o111);
    }
    // De novo, sem rede: nada a fazer.
    run(&manifest, &[OFFLINE.into()], &dir).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_install_resumes() {
    let (manifest, expected) = game();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let broken = MockServer::start().await;
    for number in [0, 1, 3] {
        serve(&broken, number, 1).await;
    }
    // O chunk 2 falha devagar, depois que os outros foram gravados.
    Mock::given(path(url(2)))
        .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_millis(50)))
        .mount(&broken)
        .await;
    assert!(run(&manifest, &[broken.uri()], &dir).await.is_err());
    assert!(
        !dir.join("Dados/b.pak").exists(),
        "arquivo incompleto visível"
    );
    // Registro cortado pela metade, como numa queda de energia.
    let mut journal = fs::OpenOptions::new()
        .append(true)
        .open(dir.join(".epic-rs/diario"))
        .unwrap();
    journal.write_all(b"c12345").unwrap();

    let server = MockServer::start().await;
    serve(&server, 2, 1).await;
    let log = run(&manifest, &[server.uri()], &dir).await.unwrap();
    assert_eq!(log[0].done, 1500);
    check(&dir, &expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn damage_on_disk_is_found_and_repaired() {
    let (manifest, expected) = game();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let broken = MockServer::start().await;
    for number in [0, 1, 3] {
        serve(&broken, number, 1).await;
    }
    Mock::given(path(url(2)))
        .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_millis(50)))
        .mount(&broken)
        .await;
    assert!(run(&manifest, &[broken.uri()], &dir).await.is_err());
    // O diário diz que o chunk 1 está em b.pak, mas o disco perdeu os dados.
    let partial = dir.join(".epic-rs/parcial/Dados/b.pak");
    let size = fs::metadata(&partial).unwrap().len();
    fs::write(&partial, vec![0; size as usize]).unwrap();

    let server = MockServer::start().await;
    serve(&server, 1, 1).await;
    serve(&server, 2, 2).await;
    run(&manifest, &[server.uri()], &dir).await.unwrap();
    check(&dir, &expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupted_chunk_falls_back_to_other_server() {
    let (manifest, expected) = game();
    let bad = MockServer::start().await;
    let mut bytes = chunk_bytes(0);
    *bytes.last_mut().unwrap() ^= 1;
    Mock::given(path_regex(".*"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
        .mount(&bad)
        .await;
    let good = MockServer::start().await;
    for number in 0..4 {
        serve(&good, number, 1).await;
    }
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    run(&manifest, &[bad.uri(), good.uri()], &dir)
        .await
        .unwrap();
    check(&dir, &expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_folder_with_user_files() {
    let (manifest, _) = game();
    let root = TempDir::new().unwrap();
    fs::write(root.path().join("save.dat"), "precioso").unwrap();
    assert!(
        run(&manifest, &[OFFLINE.into()], root.path())
            .await
            .is_err()
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn chunk_is_checked_before_use() {
    let good = chunk_bytes(1);
    assert_eq!(chunk::open(&good, &chunk_info(1)).unwrap(), content(1));
    assert!(chunk::open(&good, &chunk_info(2)).is_err());
    for end in 0..good.len() {
        assert!(chunk::open(&good[..end], &chunk_info(1)).is_err(), "{end}");
    }
    // Sem SHA-1 no manifest, vale o que está no próprio chunk.
    let mut unknown = chunk_info(1);
    unknown.hash = None;
    assert!(chunk::open(&good, &unknown).is_ok());
    let mut wrong_hash = good.clone();
    wrong_hash[41] ^= 1;
    assert!(chunk::open(&wrong_hash, &unknown).is_err());
    let mut small = chunk_info(1);
    small.window_size = 999;
    assert!(chunk::open(&good, &small).is_err());
}

#[test]
fn folders_differing_only_in_case_are_merged() {
    let mut manifest = Manifest::default();
    for path in ["Data/Som/a", "data/som/B", "DATA/c"] {
        manifest.files.push(file(path, &[]).0);
    }
    let paths = disk_paths(&manifest).unwrap();
    assert_eq!(
        paths,
        ["Data/Som/a", "Data/Som/B", "Data/c"].map(Into::into) as [std::path::PathBuf; 3]
    );
    manifest.files.push(file(".EPIC-RS/diario", &[]).0);
    assert!(disk_paths(&manifest).is_err());
}

#[test]
fn folder_name_is_safe() {
    assert_eq!(
        folder_name("STAR WARS™ Battlefront™ II: Edition", "x"),
        "STAR WARS Battlefront II Edition"
    );
    assert_eq!(folder_name("../..", "App"), "App");
    assert_eq!(folder_name("a/b", "App"), "ab");
}

/// Versão 2: `a.pak` igual, `b.pak` usa o chunk 0 (que está inteiro em `a.pak`) e o
/// 4 (novo), `jogar.sh` e `vazio` saíram.
fn second_version() -> (Manifest, Vec<(String, Vec<u8>)>) {
    let mut manifest = Manifest {
        version: 17,
        build_version: "2".into(),
        chunks: [0, 1, 4].map(chunk_info).to_vec(),
        ..Manifest::default()
    };
    let mut expected = Vec::new();
    for (entry, data) in [
        file("Dados/a.pak", &[(0, 0, 1000), (1, 0, 600)]),
        file("Dados/b.pak", &[(0, 0, 1000), (4, 0, 1000)]),
    ] {
        expected.push((entry.path.clone(), data));
        manifest.files.push(entry);
    }
    (manifest, expected)
}

async fn installed(dir: &Path) -> Manifest {
    let server = MockServer::start().await;
    for number in 0..4 {
        serve(&server, number, 1).await;
    }
    let (manifest, _) = game();
    run(&manifest, &[server.uri()], dir).await.unwrap();
    manifest
}

#[tokio::test(flavor = "multi_thread")]
async fn update_downloads_only_what_is_new() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let old = installed(&dir).await;
    fs::write(dir.join("save.dat"), "precioso").unwrap();
    let (new, expected) = second_version();
    assert_eq!(update_size(&old, &new), 500);

    let server = MockServer::start().await;
    serve(&server, 4, 1).await;
    run(&new, &[server.uri()], &dir).await.unwrap();
    check(&dir, &expected);
    assert!(!dir.join("jogar.sh").exists());
    assert!(!dir.join("vazio").exists());
    assert_eq!(fs::read(dir.join("save.dat")).unwrap(), b"precioso");
    assert!(verify(&dir, &new, &|_| {}).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn update_keeps_files_changed_by_the_user() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    installed(&dir).await;
    // Um arquivo que continua no jogo e um que saiu, ambos alterados.
    fs::write(dir.join("Dados/a.pak"), "mod").unwrap();
    fs::write(dir.join("jogar.sh"), "meu script").unwrap();
    let (new, _) = second_version();
    let server = MockServer::start().await;
    // A cópia local do chunk 0 se perdeu: ele é baixado.
    serve(&server, 0, 1).await;
    serve(&server, 4, 1).await;
    run(&new, &[server.uri()], &dir).await.unwrap();
    assert_eq!(fs::read(dir.join("Dados/a.pak")).unwrap(), b"mod");
    assert_eq!(fs::read(dir.join("jogar.sh")).unwrap(), b"meu script");
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_update_leaves_the_old_version_whole() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let old = installed(&dir).await;
    let (new, expected) = second_version();
    assert!(run(&new, &[OFFLINE.into()], &dir).await.is_err());
    assert!(verify(&dir, &old, &|_| {}).unwrap().is_empty());
    assert!(!is_mixed(&dir));

    let server = MockServer::start().await;
    serve(&server, 4, 1).await;
    run(&new, &[server.uri()], &dir).await.unwrap();
    check(&dir, &expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn swap_interrupted_halfway_is_completed_or_rolled_to_another_version() {
    for same_version in [true, false] {
        let root = TempDir::new().unwrap();
        let dir = root.path().join("Jogo");
        let old = installed(&dir).await;
        let (new, expected) = second_version();
        // Uma pasta no lugar do arquivo faz a troca falhar depois de começar.
        fs::remove_file(dir.join("Dados/b.pak")).unwrap();
        fs::create_dir_all(dir.join("Dados/b.pak/x")).unwrap();
        let server = MockServer::start().await;
        serve(&server, 4, 1).await;
        assert!(run(&new, &[server.uri()], &dir).await.is_err());
        assert!(is_mixed(&dir));
        fs::remove_dir_all(dir.join("Dados/b.pak")).unwrap();

        if same_version {
            // Tudo já tinha sido baixado.
            run(&new, &[OFFLINE.into()], &dir).await.unwrap();
            check(&dir, &expected);
        } else {
            let server = MockServer::start().await;
            for number in 1..4 {
                serve(&server, number, 1).await;
            }
            run(&old, &[server.uri()], &dir).await.unwrap();
            check(&dir, &game().1);
        }
        assert!(!is_mixed(&dir));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_finds_and_repair_fixes() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let manifest = installed(&dir).await;
    let damaged = dir.join("Dados/b.pak");
    let mut data = fs::read(&damaged).unwrap();
    data[0] ^= 1;
    fs::write(&damaged, data).unwrap();
    fs::remove_file(dir.join("jogar.sh")).unwrap();
    let problems = verify(&dir, &manifest, &|_| {}).unwrap();
    assert_eq!(
        problems,
        [
            Problem::Changed("Dados/b.pak".into()),
            Problem::Missing("jogar.sh".into())
        ]
    );

    let server = MockServer::start().await;
    // O chunk 2 está inteiro e bom dentro do próprio arquivo danificado.
    serve(&server, 1, 1).await;
    serve(&server, 3, 1).await;
    run_damaged(
        &manifest,
        &[server.uri()],
        &dir,
        &["Dados/b.pak", "jogar.sh"],
    )
    .await
    .unwrap();
    check(&dir, &game().1);
    assert!(verify(&dir, &manifest, &|_| {}).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_install_leaves_nothing_behind() {
    let (manifest, _) = game();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    assert!(!discard(&dir).unwrap(), "nem tinha começado");
    let broken = MockServer::start().await;
    serve(&broken, 0, 2).await;
    for leftover in [false, true] {
        assert!(run(&manifest, &[broken.uri()], &dir).await.is_err());
        assert!(dir.join(".epic-rs").is_dir());
        if leftover {
            fs::write(dir.join("meu.txt"), "").unwrap();
        }
        assert!(!discard(&dir).unwrap());
        assert!(!dir.join(".epic-rs").exists());
        assert_eq!(dir.exists(), leftover, "só o que não é nosso fica");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_update_keeps_the_installed_version() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let old = installed(&dir).await;
    let (_, expected) = game();
    let (new, _) = second_version();
    assert!(run(&new, &[OFFLINE.into()], &dir).await.is_err());
    assert!(discard(&dir).unwrap());
    check(&dir, &expected);
    assert!(verify(&dir, &old, &|_| {}).unwrap().is_empty());
    // Sem rede: nada ficou faltando.
    run(&old, &[OFFLINE.into()], &dir).await.unwrap();

    // No meio da troca os arquivos já são das duas versões.
    fs::write(dir.join(".epic-rs/trocando"), "").unwrap();
    assert!(discard(&dir).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn uninstall_removes_the_game_and_keeps_what_is_not_its_own() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    for extra in [false, true] {
        let manifest = installed(&dir).await;
        // Alterado pelo jogo, mas ainda é um arquivo dele.
        let first = dir.join(&disk_paths(&manifest).unwrap()[0]);
        fs::write(&first, "mudou").unwrap();
        fs::create_dir_all(dir.join(".egstore")).unwrap();
        if extra {
            fs::create_dir_all(dir.join("Dados/mods")).unwrap();
            fs::write(dir.join("Dados/mods/meu.pak"), "12345").unwrap();
        }
        assert_eq!(uninstall(&dir).unwrap(), if extra { 5 } else { 0 });
        assert_eq!(dir.exists(), extra);
        assert!(!first.exists());
    }
    assert!(dir.join("Dados/mods/meu.pak").exists());
    assert!(uninstall(&dir).is_err(), "já não é nossa");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_addon_lives_inside_the_game_without_owning_it() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let mut addon = game().0;
    addon.files = vec![
        // Outra grafia da pasta, um arquivo novo e um que já é do jogo.
        file("DADOS/extra.pak", &[(0, 0, 1000)]).0,
        file("dados/b.pak", &[(1, 600, 400), (2, 0, 1000)]).0,
    ];
    let place = Place::addon(&dir, "Extra").unwrap();
    let servers = [server.uri()];
    let install_addon = async || {
        install(
            Source {
                http: &reqwest::Client::new(),
                servers: &servers,
                addon_servers: &[],
                manifest: &addon,
                manifest_bytes: &encode(&addon),
            },
            &place,
            &Options::default(),
            &|_| {},
        )
        .await
    };
    assert!(install_addon().await.is_err(), "ainda não há jogo");
    for number in 0..4 {
        Mock::given(path(url(number)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(chunk_bytes(number)))
            .mount(&server)
            .await;
    }
    let manifest = installed(&dir).await;
    install_addon().await.unwrap();

    assert!(dir.join("Dados/extra.pak").exists());
    assert!(cfg!(windows) || !dir.join("DADOS").exists());
    assert_eq!(verify(&dir, &manifest, &|_| {}).unwrap(), []);
    assert_eq!(verify(&place, &addon, &|_| {}).unwrap(), []);

    uninstall(&place).unwrap();
    assert!(!dir.join("Dados/extra.pak").exists());
    assert!(dir.join("Dados/b.pak").exists(), "também é do jogo");
    assert_eq!(verify(&dir, &manifest, &|_| {}).unwrap(), []);

    install_addon().await.unwrap();
    assert_eq!(uninstall(&dir).unwrap(), 0, "leva os complementos junto");
    assert!(!dir.exists());
    assert!(Place::addon(&dir, "../fora").is_err());
}

/// O jogo de sempre, com `b.pak` só para quem quer inglês e `jogar.sh` para quem
/// quer inglês ou francês.
fn game_in_parts() -> Manifest {
    let (mut manifest, _) = game();
    manifest.files[1].install_tags = vec!["en".into()];
    manifest.files[2].install_tags = vec!["fr".into(), "en".into()];
    manifest
}

fn parts(tags: &[&str]) -> Options {
    Options {
        tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
        ..quick()
    }
}

fn kept(manifest: &Manifest, tags: &[&str]) -> Manifest {
    let mut manifest = manifest.clone();
    manifest.keep(&tags.iter().map(|tag| (*tag).to_owned()).collect());
    manifest
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_chosen_parts_are_downloaded() {
    let manifest = game_in_parts();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let server = MockServer::start().await;
    // O chunk 2 só serve a `b.pak`, que ficou de fora.
    for (number, times) in [(0, 1), (1, 1), (2, 0), (3, 1)] {
        serve(&server, number, times).await;
    }
    let servers = [server.uri()];
    run_with(&manifest, &servers, &dir, &parts(&["fr"]))
        .await
        .unwrap();
    assert!(dir.join("Dados/a.pak").exists() && dir.join("jogar.sh").exists());
    assert!(!dir.join("Dados/b.pak").exists());
    assert_eq!(
        chosen_tags(&dir).unwrap(),
        Some(BTreeSet::from(["fr".to_owned()]))
    );
    let wanted = kept(&manifest, &["fr"]);
    assert!(verify(&dir, &wanted, &|_| {}).unwrap().is_empty());
    server.verify().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_can_be_added_and_removed_later() {
    let manifest = game_in_parts();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let server = MockServer::start().await;
    // O chunk 1 está só em parte em `a.pak`, então é baixado de novo para `b.pak`.
    for (number, times) in [(0, 1), (1, 2), (2, 1), (3, 1)] {
        serve(&server, number, times).await;
    }
    let servers = [server.uri()];
    run_with(&manifest, &servers, &dir, &parts(&["fr"]))
        .await
        .unwrap();

    let (_, expected) = game();
    run_with(&manifest, &servers, &dir, &quick()).await.unwrap();
    check(&dir, &expected);
    assert_eq!(chosen_tags(&dir).unwrap(), None, "agora está inteiro");

    // Tirar uma parte não precisa de rede e não mexe no resto.
    fs::write(dir.join("save.dat"), "precioso").unwrap();
    run_with(&manifest, &[OFFLINE.into()], &dir, &parts(&[]))
        .await
        .unwrap();
    assert!(dir.join("Dados/a.pak").exists() && dir.join("save.dat").exists());
    assert!(!dir.join("Dados/b.pak").exists() && !dir.join("jogar.sh").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_change_of_parts_keeps_the_previous_choice() {
    let manifest = game_in_parts();
    let root = TempDir::new().unwrap();
    let dir = root.path().join("Jogo");
    let server = MockServer::start().await;
    for number in [0, 1, 3] {
        serve(&server, number, 1).await;
    }
    run_with(&manifest, &[server.uri()], &dir, &parts(&["fr"]))
        .await
        .unwrap();
    let before = chosen_tags(&dir).unwrap();
    assert!(
        run_with(&manifest, &[OFFLINE.into()], &dir, &quick())
            .await
            .is_err()
    );
    assert!(discard(&dir).unwrap());
    assert_eq!(chosen_tags(&dir).unwrap(), before);
    let wanted = kept(&manifest, &["fr"]);
    assert!(verify(&dir, &wanted, &|_| {}).unwrap().is_empty());
}
