use std::io::Write;

use epic_rs::{
    api::launcher::fetch_manifest,
    library::GameEntry,
    manifest::{Guid, Manifest, sha1},
};
use flate2::{Compression, write::ZlibEncoder};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, path, query_param},
};

fn text(value: &str) -> Vec<u8> {
    if value.is_empty() {
        return vec![0; 4];
    }
    let mut out = (value.len() as i32 + 1).to_le_bytes().to_vec();
    out.extend(value.as_bytes());
    out.push(0);
    out
}

fn wide(value: &str) -> Vec<u8> {
    let units: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let mut out = (-(units.len() as i32)).to_le_bytes().to_vec();
    out.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    out
}

fn section(content: Vec<u8>) -> Vec<u8> {
    let mut out = (content.len() as u32 + 4).to_le_bytes().to_vec();
    out.extend(content);
    out
}

fn guid_bytes() -> Vec<u8> {
    [1u32, 2, 3, 4]
        .iter()
        .flat_map(|n| n.to_le_bytes())
        .collect()
}

/// Corpo com um chunk de 100 bytes e um arquivo que usa 30 deles.
fn body(file: Vec<u8>, part_offset: u32) -> Vec<u8> {
    let meta = [
        vec![0],
        17u32.to_le_bytes().to_vec(),
        vec![0],
        0u32.to_le_bytes().to_vec(),
        text("App"),
        text("1.0"),
        text("jogo.exe"),
        text("-x"),
        0u32.to_le_bytes().to_vec(),
        text(""),
        text(""),
        text(""),
        // Campo de uma versão futura: deve ser pulado.
        vec![9; 7],
    ]
    .concat();
    let chunks = [
        vec![0],
        1u32.to_le_bytes().to_vec(),
        guid_bytes(),
        7u64.to_le_bytes().to_vec(),
        vec![5; 20],
        vec![42],
        100u32.to_le_bytes().to_vec(),
        60u64.to_le_bytes().to_vec(),
    ]
    .concat();
    let part = [
        guid_bytes(),
        part_offset.to_le_bytes().to_vec(),
        30u32.to_le_bytes().to_vec(),
    ]
    .concat();
    let files = [
        vec![0],
        1u32.to_le_bytes().to_vec(),
        file,
        text(""),
        vec![6; 20],
        vec![4],
        1u32.to_le_bytes().to_vec(),
        text("hd"),
        1u32.to_le_bytes().to_vec(),
        section(part),
    ]
    .concat();
    [section(meta), section(chunks), section(files)].concat()
}

fn pack(body: &[u8], compress: bool) -> Vec<u8> {
    let stored = if compress {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(body).unwrap();
        encoder.finish().unwrap()
    } else {
        body.to_vec()
    };
    [
        &0x44BE_C00C_u32.to_le_bytes()[..],
        &41u32.to_le_bytes(),
        &(body.len() as u32).to_le_bytes(),
        &(stored.len() as u32).to_le_bytes(),
        &sha1(body),
        &[u8::from(compress)],
        &17u32.to_le_bytes(),
        &stored,
    ]
    .concat()
}

fn json_manifest() -> Value {
    let id = "00000001000000020000000300000004";
    json!({
        "ManifestFileVersion": "013000000000",
        "bIsFileData": false,
        "AppNameString": "App",
        "BuildVersionString": "1.0",
        "LaunchExeString": "jogo.exe",
        "FileManifestList": [{
            "Filename": "dados/a.pak",
            "FileHash": "006".repeat(20),
            "FileChunkParts": [{"Guid": id, "Offset": "010000000000", "Size": "000001000000"}]
        }],
        "ChunkHashList": {id: "007000000000000000000000"},
        "ChunkShaList": {id: "05".repeat(20)},
        "DataGroupList": {id: "042"},
        "ChunkFilesizeList": {id: "060000000000000000000000"}
    })
}

#[test]
fn reads_binary_compressed_or_not() {
    let body = body(text("dados\\a.pak"), 70);
    for compress in [true, false] {
        let manifest = Manifest::parse(&pack(&body, compress)).unwrap();
        assert_eq!(manifest.version, 17);
        assert_eq!(manifest.launch_exe, "jogo.exe");
        assert_eq!(manifest.launch_command, "-x");
        assert_eq!(manifest.chunks[0].guid, Guid([1, 2, 3, 4]));
        assert_eq!(manifest.chunks[0].group, 42);
        assert_eq!(manifest.files[0].path, "dados/a.pak");
        assert_eq!(manifest.files[0].install_tags, ["hd"]);
        assert!(manifest.files[0].executable);
        assert_eq!(
            (manifest.install_size(), manifest.download_size()),
            (30, 60)
        );
    }
}

#[test]
fn reads_utf16_names() {
    let manifest = Manifest::parse(&pack(&body(wide("música/ação™.ogg"), 0), true)).unwrap();
    assert_eq!(manifest.files[0].path, "música/ação™.ogg");
}

#[test]
fn reads_json() {
    let manifest = Manifest::parse(json_manifest().to_string().as_bytes()).unwrap();
    assert_eq!(manifest.version, 13);
    let chunk = &manifest.chunks[0];
    assert_eq!(chunk.guid, Guid([1, 2, 3, 4]));
    assert_eq!(
        (chunk.rolling_hash, chunk.group, chunk.file_size),
        (7, 42, 60)
    );
    assert_eq!(chunk.hash, Some([5; 20].into()));
    assert_eq!(manifest.files[0].hash, [6; 20].into());
    assert_eq!(manifest.files[0].parts[0].offset, 10);
    assert_eq!(manifest.install_size(), 256);
}

#[test]
fn refuses_paths_outside_the_game_folder() {
    for path in [
        "../fora",
        "a\\..\\..\\b",
        "/etc/passwd",
        "C:\\x",
        "a//b",
        "",
    ] {
        let bytes = pack(&body(text(path), 0), true);
        assert!(Manifest::parse(&bytes).is_err(), "{path:?}");
        let mut json = json_manifest();
        json["FileManifestList"][0]["Filename"] = path.into();
        assert!(
            Manifest::parse(json.to_string().as_bytes()).is_err(),
            "{path:?}"
        );
    }
}

#[test]
fn refuses_inconsistent_or_damaged_data() {
    // O trecho passaria do fim do chunk.
    assert!(Manifest::parse(&pack(&body(text("a"), 71), true)).is_err());
    let mut json = json_manifest();
    json["ChunkHashList"] = json!({});
    assert!(Manifest::parse(json.to_string().as_bytes()).is_err());

    let good = pack(&body(text("a"), 0), false);
    for end in 0..good.len() {
        assert!(Manifest::parse(&good[..end]).is_err(), "cortado em {end}");
    }
    let mut flipped = good.clone();
    *flipped.last_mut().unwrap() ^= 1;
    assert!(Manifest::parse(&flipped).is_err());
}

#[tokio::test]
async fn falls_back_to_the_next_server_and_checks_hash() {
    let server = MockServer::start().await;
    Mock::given(path(
        "/launcher/api/public/assets/v2/platform/Windows/namespace/ns/catalogItem/cat/app/App/label/Live",
    ))
    .and(header("authorization", "Bearer segredo"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"elements": [{
        "hash": hex::encode(sha1(b"certo")),
        "manifests": [
            {"uri": format!("{}/ruim", server.uri())},
            {"uri": format!("{}/bom", server.uri()),
             "queryParams": [{"name": "tk", "value": "a=1~b"}]}
        ]
    }]})))
    .mount(&server)
    .await;
    Mock::given(path("/ruim"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes("errado"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/bom"))
        .and(query_param("tk", "a=1~b"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes("certo"))
        .expect(1)
        .mount(&server)
        .await;
    let game = GameEntry {
        title: "Jogo".into(),
        app_name: "App".into(),
        catalog_item_id: "cat".into(),
        namespace: "ns".into(),
        ..GameEntry::default()
    };
    let download = fetch_manifest(&reqwest::Client::new(), "segredo", &server.uri(), &game)
        .await
        .unwrap();
    assert_eq!(download.bytes, b"certo");
    // O servidor que funcionou vem primeiro; ambos servem os chunks.
    assert_eq!(download.servers, [server.uri(), server.uri()]);
}

/// Confere manifests reais: `EPIC_RS_MANIFESTS=<pasta> cargo test -- --ignored`.
#[test]
#[ignore = "precisa de manifests baixados"]
fn reads_real_manifests() {
    let dir = std::env::var("EPIC_RS_MANIFESTS").unwrap();
    let mut failures = 0;
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in &entries {
        match Manifest::parse(&std::fs::read(path).unwrap()) {
            Ok(m) => {
                match epic_rs::download::install::disk_paths(&m) {
                    Ok(paths) => {
                        let changed = m
                            .files
                            .iter()
                            .zip(&paths)
                            .filter(|(file, path)| path.as_os_str() != file.path.as_str())
                            .count();
                        if changed > 0 {
                            println!("{} UNIFICADOS {changed}", m.launch_exe);
                        }
                    }
                    Err(error) => {
                        failures += 1;
                        println!("{} FALHOU: {error:#}", m.launch_exe);
                    }
                }
                println!(
                    "{} {} v{} arquivos={} chunks={} disco={} download={} exe={:?}",
                    path.file_name().unwrap().display(),
                    m.app_name,
                    m.version,
                    m.files.len(),
                    m.chunks.len(),
                    m.install_size(),
                    m.download_size(),
                    m.launch_exe
                );
            }
            Err(error) => {
                failures += 1;
                println!("{} FALHOU: {error:#}", path.display());
            }
        }
    }
    assert!(!entries.is_empty());
    assert_eq!(failures, 0);
}
