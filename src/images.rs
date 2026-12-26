//! Fetches Crunchyroll artwork once and keeps it on disk. An image's address contains a hash of
//! its content, so a changed image always has a new address and a stored one never goes stale.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::redirect;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use url::Url;

const LARGEST_IMAGE: usize = 25 * 1024 * 1024;
const LARGEST_CACHE: u64 = 512 * 1024 * 1024;
/// Checking the size of the cache takes a while, so it is not done after every image.
const WRITES_BETWEEN_CHECKS: u64 = 64;

pub struct Image {
    pub tag: String,
    pub content_type: String,
    pub content: Bytes,
}

#[derive(Debug, PartialEq)]
pub enum ImageError {
    /// The address is not one this app may fetch.
    NotAllowed(&'static str),
    /// Crunchyroll did not send a usable image.
    Unavailable(&'static str),
}

pub struct ImageCache {
    dir: PathBuf,
    client: reqwest::Client,
    writes: AtomicU64,
    cleaning: Arc<Mutex<()>>,
}

impl ImageCache {
    pub fn new(dir: PathBuf) -> reqwest::Result<Self> {
        // A redirect could lead away from Crunchyroll, so none is followed.
        let client = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            dir,
            client,
            writes: AtomicU64::new(0),
            cleaning: Arc::default(),
        })
    }

    pub async fn get(&self, address: &str) -> Result<Image, ImageError> {
        let url = Url::parse(address)
            .map_err(|_| ImageError::NotAllowed("A valid absolute image url is required"))?;
        if !is_crunchyroll(&url) {
            return Err(ImageError::NotAllowed(
                "Only Crunchyroll image URLs are allowed",
            ));
        }
        // A page of full-size posters is about 20 MB. Crunchyroll's own image service sends the
        // same pictures as WebP at a fraction of that.
        if let Some(smaller) = small_webp(&url) {
            let tag = hash(&format!("webp-v1|{address}"));
            if let Some(image) = self.stored(&tag, "webp").await {
                return Ok(image);
            }
            match self.fetch(smaller, Some("image/webp")).await {
                Ok((kind, content)) if kind.as_deref() == Some("image/webp") => {
                    return Ok(self.store(tag, "webp", kind, content).await);
                }
                Ok(_) => {}
                Err(error) => tracing::debug!("No small version of {address}: {error}"),
            }
        }
        let tag = hash(address);
        let extension = extension(url.path());
        if let Some(image) = self.stored(&tag, extension).await {
            return Ok(image);
        }
        let (kind, content) = self.fetch(url, None).await.map_err(|error| {
            tracing::warn!("Failed to fetch the image {address}: {error}");
            ImageError::Unavailable("Failed to fetch image")
        })?;
        Ok(self.store(tag, extension, kind, content).await)
    }

    async fn stored(&self, tag: &str, extension: &str) -> Option<Image> {
        let content = tokio::fs::read(self.dir.join(format!("{tag}.{extension}")))
            .await
            .ok()?;
        Some(Image {
            tag: tag.to_owned(),
            content_type: content_type(extension).to_owned(),
            content: content.into(),
        })
    }

    async fn fetch(
        &self,
        url: Url,
        accept: Option<&'static str>,
    ) -> Result<(Option<String>, Bytes), String> {
        let mut request = self.client.get(url);
        if let Some(accept) = accept {
            request = request.header(ACCEPT, HeaderValue::from_static(accept));
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        let kind = image_type(response.headers());
        let mut content = Vec::new();
        let mut parts = response.bytes_stream();
        while let Some(part) = parts.next().await {
            content.extend_from_slice(&part.map_err(|e| e.to_string())?);
            if content.len() > LARGEST_IMAGE {
                return Err("the image is too large".into());
            }
        }
        if content.is_empty() {
            return Err("the image is empty".into());
        }
        Ok((kind, content.into()))
    }

    /// Keeps the image for next time. If that fails, it is still shown this time.
    async fn store(
        &self,
        tag: String,
        extension: &str,
        kind: Option<String>,
        content: Bytes,
    ) -> Image {
        let write = self.writes.fetch_add(1, Ordering::Relaxed) + 1;
        let path = self.dir.join(format!("{tag}.{extension}"));
        let partial = self.dir.join(format!("{tag}.{write}.tmp"));
        let saved = async {
            tokio::fs::create_dir_all(&self.dir).await?;
            tokio::fs::write(&partial, &content).await?;
            tokio::fs::rename(&partial, &path).await
        };
        if let Err(error) = saved.await {
            tracing::warn!("Failed to store an image: {error}");
            let _ = tokio::fs::remove_file(&partial).await;
        } else if write.is_multiple_of(WRITES_BETWEEN_CHECKS) {
            self.clean_up();
        }
        let content_type = kind.unwrap_or_else(|| content_type(extension).to_owned());
        Image {
            tag,
            content_type,
            content,
        }
    }

    fn clean_up(&self) {
        let Ok(turn) = self.cleaning.clone().try_lock_owned() else {
            return;
        };
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = remove_oldest(&dir, LARGEST_CACHE) {
                tracing::warn!("Failed to clean up stored images: {error}");
            }
            drop(turn);
        });
    }
}

/// Brings the folder down to 80% of the limit once it is over, oldest files first.
fn remove_oldest(dir: &Path, limit: u64) -> std::io::Result<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let details = entry.metadata()?;
        if details.is_file() {
            files.push((details.modified()?, details.len(), entry.path()));
        }
    }
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    if total <= limit {
        return Ok(());
    }
    files.sort();
    for (_, size, path) in files {
        if total <= limit / 5 * 4 {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
    Ok(())
}

fn is_crunchyroll(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https" && (host == "crunchyroll.com" || host.ends_with(".crunchyroll.com"))
}

/// The WebP version of a catalog thumbnail:
/// `www.crunchyroll.com/imgsrv/display/thumbnail/480x720/<path>` becomes
/// `imgsrv.crunchyroll.com/cdn-cgi/image/fit=contain,format=webp,quality=85,width=480/<path>`.
fn small_webp(url: &Url) -> Option<Url> {
    static THUMBNAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/imgsrv/display/thumbnail/([0-9]{2,4})x[0-9]{2,4}/(.+)$").unwrap()
    });
    if url.host_str() != Some("www.crunchyroll.com") {
        return None;
    }
    let parts = THUMBNAIL.captures(url.path())?;
    let (width, path) = (&parts[1], &parts[2]);
    let address = format!(
        "https://imgsrv.crunchyroll.com/cdn-cgi/image/fit=contain,format=webp,quality=85,width={width}/{path}"
    );
    Url::parse(&address).ok()
}

fn image_type(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(CONTENT_TYPE)?.to_str().ok()?;
    let kind = value.split(';').next()?.trim().to_ascii_lowercase();
    kind.starts_with("image/").then_some(kind)
}

fn extension(path: &str) -> &'static str {
    match path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "png",
        Some("webp") => "webp",
        Some("gif") => "gif",
        Some("avif") => "avif",
        _ => "jpg",
    }
}

fn content_type(extension: &str) -> &'static str {
    match extension {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        _ => "image/jpeg",
    }
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTER: &str =
        "https://www.crunchyroll.com/imgsrv/display/thumbnail/480x720/catalog/crunchyroll/abc.png";

    #[test]
    fn catalog_thumbnails_have_a_small_version() {
        let small = |address| small_webp(&Url::parse(address).unwrap()).map(String::from);
        assert_eq!(
            small(POSTER).as_deref(),
            Some("https://imgsrv.crunchyroll.com/cdn-cgi/image/fit=contain,format=webp,quality=85,width=480/catalog/crunchyroll/abc.png")
        );
        assert_eq!(
            small("https://static.crunchyroll.com/assets/avatar/170x170/a.png"),
            None
        );
        assert_eq!(
            small("https://www.crunchyroll.com/other/480x720/a.png"),
            None
        );
    }

    #[tokio::test]
    async fn only_crunchyroll_is_contacted() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ImageCache::new(dir.path().into()).unwrap();
        for address in [
            "",
            "image.png",
            "http://www.crunchyroll.com/a.png",
            "https://evilcrunchyroll.com/a.png",
            "https://crunchyroll.com.evil.example/a.png",
            "https://127.0.0.1/a.png",
        ] {
            assert!(
                matches!(cache.get(address).await, Err(ImageError::NotAllowed(_))),
                "{address}"
            );
        }
    }

    #[tokio::test]
    async fn a_stored_image_is_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ImageCache::new(dir.path().into()).unwrap();
        let tag = hash(&format!("webp-v1|{POSTER}"));
        cache
            .store(tag.clone(), "webp", None, Bytes::from_static(b"picture"))
            .await;
        let image = cache.get(POSTER).await.ok().unwrap();
        assert_eq!(
            (image.tag, image.content_type.as_str()),
            (tag, "image/webp")
        );
        assert_eq!(image.content, "picture");
    }

    #[test]
    fn the_oldest_images_go_first() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now();
        for age in 0..10 {
            let path = dir.path().join(format!("{age}.webp"));
            std::fs::write(&path, [0; 100]).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(now - Duration::from_secs(age * 60))
                .unwrap();
        }
        remove_oldest(dir.path(), 1000).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 10);
        remove_oldest(dir.path(), 500).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["0.webp", "1.webp", "2.webp", "3.webp"]);
    }
}
