//! Capas dos jogos, guardadas em disco para abrir na hora e sem internet.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use anyhow::{Context, Result};
use epic_rs::i18n::tr;
use epic_rs::manifest::sha1;
use image::{ImageReader, imageops::FilterType};
use reqwest::Client;
use slint::{Rgb8Pixel, SharedPixelBuffer};
use tokio::sync::Semaphore;

pub type Pixels = SharedPixelBuffer<Rgb8Pixel>;

#[derive(Clone)]
pub struct Covers {
    http: Client,
    dir: PathBuf,
    /// Poucas por vez, para não disputar a internet com um download.
    turns: Arc<Semaphore>,
    /// As da loja e os banners não esperam a fila das capas. Na primeira vez a Epic
    /// leva um ou dois segundos para reduzir cada uma, sem gastar a internet daqui.
    banner_turns: Arc<Semaphore>,
}

impl Covers {
    pub fn new(http: Client, cache_dir: &Path) -> Self {
        Self {
            http,
            dir: cache_dir.join("covers"),
            turns: Arc::new(Semaphore::new(6)),
            banner_turns: Arc::new(Semaphore::new(12)),
        }
    }

    /// Se as imagens passarem de `limit` bytes, apaga as menos usadas até sobrar
    /// três quartos disso.
    pub fn clean(&self, limit: u64) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let data = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((data.modified().ok()?, data.len(), entry.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|file| file.1).sum();
        if total <= limit {
            return;
        }
        files.sort();
        for (_, size, path) in files {
            if total <= limit / 4 * 3 {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }

    /// O arquivo de uma imagem já carregada, para quem só aceita arquivos.
    pub fn file(&self, url: &str, width: u32, height: u32) -> PathBuf {
        let name = hex(&sha1(format!("{url} {width}x{height}").as_bytes()));
        self.dir.join(name)
    }

    /// Imagem recortada para preencher `width` x `height`.
    pub async fn load(&self, url: &str, width: u32, height: u32) -> Result<Pixels> {
        let turns = if width > height {
            &self.banner_turns
        } else {
            &self.turns
        };
        let _turn = turns.acquire().await?;
        let path = self.file(url, width, height);
        let cached = path.clone();
        let found = tokio::task::spawn_blocking(move || {
            let pixels = decode(&fs::read(&cached)?, width, height)?;
            // A faxina apaga primeiro o que ficou mais tempo sem uso.
            let used = fs::File::options().append(true).open(&cached);
            let _ = used.and_then(|file| file.set_modified(SystemTime::now()));
            anyhow::Ok(pixels)
        })
        .await?;
        if let Ok(pixels) = found {
            return Ok(pixels);
        }
        // Não havia, ou o arquivo está estragado. O servidor já manda reduzida.
        let bytes = self
            .http
            .get(reduced(url, width, height))
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let pixels = decode(&bytes, width, height)?;
            // Falhar ao guardar não impede de mostrar.
            let temporary = path.with_extension("tmp");
            let _ = fs::create_dir_all(dir)
                .and_then(|()| fs::write(&temporary, &bytes))
                .and_then(|()| fs::rename(&temporary, &path));
            Ok(pixels)
        })
        .await?
    }
}

/// Os ícones das conquistas e as imagens das outras lojas não aceitam esses parâmetros.
fn reduced(url: &str, width: u32, height: u32) -> String {
    let others = [
        "/epic-achievements/",
        ".gog-statics.com/",
        "//img.itch.zone/",
    ];
    if others.iter().any(|part| url.contains(part)) {
        return url.to_owned();
    }
    format!("{url}?w={width}&h={height}&resize=1&quality=medium")
}

/// Uma imagem do disco da pessoa.
pub fn read(path: &Path, width: u32, height: u32) -> Result<Pixels> {
    let bytes = fs::read(path).with_context(|| tr!("não consegui ler {}", path.display()))?;
    decode(&bytes, width, height)
}

fn decode(bytes: &[u8], width: u32, height: u32) -> Result<Pixels> {
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let image = reader
        .decode()
        .context(tr!("imagem inválida"))?
        .resize_to_fill(width, height, FilterType::Triangle)
        .into_rgb8();
    Ok(SharedPixelBuffer::clone_from_slice(
        image.as_raw(),
        width,
        height,
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    use super::*;

    #[test]
    fn achievement_icons_are_asked_for_as_they_are() {
        let icon = "https://x/epic-achievements/a/icons/b";
        assert_eq!(reduced(icon, 96, 96), icon);
        assert!(reduced("https://x/capa", 6, 8).starts_with("https://x/capa?w=6&h=8"));
    }

    #[test]
    fn cleaning_keeps_the_most_recently_used() {
        let dir = tempfile::TempDir::new().unwrap();
        let covers = Covers::new(Client::new(), dir.path());
        fs::create_dir_all(&covers.dir).unwrap();
        for age in 0..10 {
            let file = fs::File::create(covers.dir.join(age.to_string())).unwrap();
            file.set_len(100).unwrap();
            let time = SystemTime::now() - std::time::Duration::from_hours(age);
            file.set_modified(time).unwrap();
        }
        covers.clean(1000);
        assert_eq!(fs::read_dir(&covers.dir).unwrap().count(), 10);
        covers.clean(800);
        assert_eq!(fs::read_dir(&covers.dir).unwrap().count(), 6);
        assert!(covers.dir.join("0").exists() && !covers.dir.join("9").exists());
    }

    #[tokio::test]
    async fn caches_and_replaces_a_damaged_file() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(30, 10, image::Rgba([9, 8, 7, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let server = MockServer::start().await;
        Mock::given(path("/capa"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(png.into_inner()))
            .expect(2)
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let covers = Covers::new(Client::new(), dir.path());
        let url = format!("{}/capa", server.uri());
        for _ in 0..2 {
            let pixels = covers.load(&url, 6, 8).await.unwrap();
            assert_eq!((pixels.width(), pixels.height()), (6, 8));
            assert_eq!(pixels.as_slice()[0], Rgb8Pixel::new(9, 8, 7));
        }
        let file = fs::read_dir(dir.path().join("covers")).unwrap().next();
        fs::write(file.unwrap().unwrap().path(), "lixo").unwrap();
        covers.load(&url, 6, 8).await.unwrap();
        assert!(
            covers
                .load(&format!("{}/nada", server.uri()), 6, 8)
                .await
                .is_err()
        );
    }
}
