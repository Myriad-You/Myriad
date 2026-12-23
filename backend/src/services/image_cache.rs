//! 图片缓存服务
//!
//! 把订阅封面和正文里的外链图片下载到本站，按同源地址提供。
//! Notion 这类带签名的临时链接过期后也还能看。

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::fs;
use tokio::io::AsyncWriteExt;
#[cfg(test)]
use uuid::Uuid;

fn cache_io_error(action: &str, error: std::io::Error) -> String {
    tracing::error!(%error, action, "image cache io failed");
    match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            format!("{action}: storage is not writable")
        }
        ErrorKind::StorageFull => format!("{action}: not enough disk space"),
        ErrorKind::AlreadyExists => format!("{action}: already exists"),
        ErrorKind::NotFound => format!("{action}: path not found"),
        _ => format!("{action} failed"),
    }
}

/// 最大图片大小（`MAX_IMAGE_SIZE` = 10 MiB）
const MAX_IMAGE_SIZE: usize = 10 * 1024 * 1024;

/// 图片缓存服务
#[derive(Clone)]
pub struct ImageCacheService {
    cache_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredImage {
    pub url: String,
    pub created: bool,
}

impl Default for ImageCacheService {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageCacheService {
    pub fn new() -> Self {
        let cache_dir = crate::services::data_paths::paths().cache_images.clone();

        Self { cache_dir }
    }

    /// A cache rooted at `cache_dir` instead of the configured data path.
    #[cfg(test)]
    pub fn at(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    /// 生成 URL 的缓存文件名（基于 SHA256 哈希）
    fn generate_cache_filename(url: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let hash = hasher.finalize();
        hex::encode(hash)
    }

    /// 头像的缓存文件名，算法带本站密钥。
    ///
    /// 这个名字会出现在公开的跳转地址里。只对地址做普通哈希的话，拿着一批候选地址
    /// 逐个算一遍，就能认出某人用的是哪一个，也就认出了他在别处的账号。
    fn avatar_cache_filename(url: &str) -> String {
        static KEY: OnceLock<[u8; 32]> = OnceLock::new();
        let key = KEY.get_or_init(|| {
            crate::services::data_key::data_key().derive_subkey("avatar-cache-name-v1")
        });
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
        mac.update(url.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// 从 URL 推断文件扩展名
    fn infer_extension(url: &str, content_type: Option<&str>) -> &'static str {
        // 优先从 Content-Type 推断
        if let Some(ct) = content_type {
            match ct {
                _ if ct.contains("jpeg") || ct.contains("jpg") => return "jpg",
                _ if ct.contains("png") => return "png",
                _ if ct.contains("gif") => return "gif",
                _ if ct.contains("webp") => return "webp",
                _ if ct.contains("svg") => return "svg",
                _ if ct.contains("avif") => return "avif",
                _ => {}
            }
        }

        // 从 URL 路径推断
        let url_lower = url.to_lowercase();
        if url_lower.contains(".jpg") || url_lower.contains(".jpeg") {
            "jpg"
        } else if url_lower.contains(".png") {
            "png"
        } else if url_lower.contains(".gif") {
            "gif"
        } else if url_lower.contains(".webp") {
            "webp"
        } else if url_lower.contains(".svg") {
            "svg"
        } else if url_lower.contains(".avif") {
            "avif"
        } else {
            // 默认 jpg
            "jpg"
        }
    }

    /// 确保缓存目录存在
    async fn ensure_cache_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.cache_dir)
            .await
            .map_err(|e| cache_io_error("Failed to create cache directory", e))
    }

    /// 获取缓存文件路径
    fn get_cache_path(&self, filename: &str, ext: &str) -> PathBuf {
        // 使用两级目录结构避免单目录文件过多
        // 例如: cache/images/ab/abcdef1234...jpg
        let subdir = &filename[..2.min(filename.len())];
        self.cache_dir
            .join(subdir)
            .join(format!("{}.{}", filename, ext))
    }

    /// 检查缓存是否存在
    pub async fn get_cached_url(&self, original_url: &str) -> Option<String> {
        self.cached_url_for(&Self::generate_cache_filename(original_url))
    }

    fn cached_url_for(&self, filename: &str) -> Option<String> {
        // 检查常见扩展名
        let extensions = ["jpg", "png", "gif", "webp", "svg", "avif"];
        for ext in extensions {
            let path = self.get_cache_path(filename, ext);
            if path.exists() {
                // 返回相对于服务器的 URL
                let subdir = &filename[..2.min(filename.len())];
                return Some(format!(
                    "/api/phantasi/image-cache/{}/{}.{}",
                    subdir, filename, ext
                ));
            }
        }

        None
    }

    /// 下载并缓存图片
    /// 返回缓存后的本地 URL 路径
    pub async fn cache_image(&self, url: &str) -> Result<String, String> {
        self.cache_image_as(url, Self::generate_cache_filename(url))
            .await
    }

    /// 同 [`Self::cache_image`]，但文件名认不出原始地址。
    pub async fn cache_avatar(&self, url: &str) -> Result<String, String> {
        let filename = Self::avatar_cache_filename(url);
        self.keep_earlier_avatar(url, &filename).await;
        self.cache_image_as(url, filename).await
    }

    /// 以前头像也按 [`Self::generate_cache_filename`] 存。上游的图可能已经没了，
    /// 所以已有的那份接着用。旧名字不删：正文或封面可能引用着同一个地址。
    async fn keep_earlier_avatar(&self, url: &str, filename: &str) {
        if self.cached_url_for(filename).is_some() {
            return;
        }
        let Some(earlier) = self
            .get_cached_url(url)
            .await
            .and_then(|address| self.display_path_for_public_url(&address))
        else {
            return;
        };
        let Some(ext) = earlier.extension().and_then(|ext| ext.to_str()) else {
            return;
        };
        let path = self.get_cache_path(filename, ext);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent).await;
        }
        // 链不上就当没有，后面照常下载。
        if let Err(error) = fs::hard_link(&earlier, &path).await {
            tracing::debug!(%error, "earlier avatar file not reused");
        }
    }

    async fn cache_image_as(&self, url: &str, filename: String) -> Result<String, String> {
        // 先检查是否已缓存
        if let Some(cached_url) = self.cached_url_for(&filename) {
            tracing::debug!(cached = %cached_url, "Image already cached");
            return Ok(cached_url);
        }

        // 确保目录存在
        self.ensure_cache_dir().await?;

        // SSRF 防护：阻止请求内网地址
        if crate::federation::types::is_internal_url(url) {
            return Err("This address is not allowed".to_string());
        }

        let (target_url, client) = crate::services::outbound_security::build_public_http_client(
            url,
            Duration::from_secs(30),
            Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36"),
        )
        .await?;

        // 下载图片
        tracing::info!(host = %url.split('/').nth(2).unwrap_or("-"), "Caching image");
        let response = client.get(target_url).send().await.map_err(|e| {
            // reqwest 的错误文字带完整地址，查询串里常有签名。
            let e = e.without_url();
            tracing::warn!(error = %e, "Failed to download image");
            "Failed to download image".to_string()
        })?;

        if !response.status().is_success() {
            return Err(format!("HTTP error: {}", response.status()));
        }

        // 获取 Content-Type
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        // 若带 Content-Type，必须是 image/*；缺 CT 则放过
        if let Some(ref ct) = content_type {
            if !ct.starts_with("image/") {
                return Err(format!("Not an image: {}", ct));
            }
        }

        // Enforce the existing image limit before buffering the entire response.
        let data = myriad_outbound::read_limited_body(response, MAX_IMAGE_SIZE).await?;

        let ext = Self::infer_extension(url, content_type.as_deref());
        let cache_path = self.get_cache_path(&filename, ext);

        // 确保子目录存在
        if let Some(parent) = cache_path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|e| cache_io_error("Failed to create cache subdirectory", e))?;
        }

        // 写入文件
        let mut file = fs::File::create(&cache_path)
            .await
            .map_err(|e| cache_io_error("Failed to create cache file", e))?;

        file.write_all(&data)
            .await
            .map_err(|e| cache_io_error("Failed to write cache file", e))?;

        let subdir = &filename[..2.min(filename.len())];
        let cached_url = format!("/api/phantasi/image-cache/{}/{}.{}", subdir, filename, ext);

        tracing::info!(cached = %cached_url, "Image cached");
        Ok(cached_url)
    }

    /// Cache-only content-addressed write. Persistent producers must not use this.
    #[cfg(test)]
    pub async fn store_cache_bytes(
        &self,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<StoredImage, String> {
        if bytes.is_empty() {
            return Err("generated image is empty".to_string());
        }
        if bytes.len() > MAX_IMAGE_SIZE {
            return Err(format!("Image too large: {} bytes", bytes.len()));
        }
        self.ensure_cache_dir().await?;
        let filename = {
            let mut hasher = Sha256::new();
            hasher.update(bytes);
            hex::encode(hasher.finalize())
        };
        let ext = Self::infer_extension("", Some(media_type));
        let cache_path = self.get_cache_path(&filename, ext);
        let subdir = &filename[..2.min(filename.len())];
        let url = format!("/api/phantasi/image-cache/{}/{}.{}", subdir, filename, ext);
        if cache_path.exists() {
            return Ok(StoredImage {
                url,
                created: false,
            });
        }
        if let Some(parent) = cache_path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|e| cache_io_error("Failed to create cache subdirectory", e))?;
        }
        let temporary_path = cache_path.with_extension(format!("{ext}.{}.tmp", Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
            .await
            .map_err(|e| cache_io_error("Failed to create cache file", e))?;
        if let Err(error) = file.write_all(bytes).await {
            drop(file);
            let _ = fs::remove_file(&temporary_path).await;
            return Err(cache_io_error("Failed to write cache file", error));
        }
        if let Err(error) = file.flush().await {
            drop(file);
            let _ = fs::remove_file(&temporary_path).await;
            return Err(cache_io_error("Failed to flush cache file", error));
        }
        drop(file);
        let created = match fs::hard_link(&temporary_path, &cache_path).await {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => {
                let _ = fs::remove_file(&temporary_path).await;
                return Err(cache_io_error("Failed to publish cache file", error));
            }
        };
        let _ = fs::remove_file(&temporary_path).await;
        Ok(StoredImage { url, created })
    }

    pub async fn remove_stored_url(&self, url: &str) -> Result<(), String> {
        let path = self
            .local_path_for_public_url(url)
            .ok_or_else(|| "generated image URL is not a local cache asset".to_string())?;
        match fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(cache_io_error("Failed to remove generated image", error)),
        }
    }

    /// Resolve a public `/api/phantasi/image-cache/{subdir}/{sha256}.{ext}` URL to a local path.
    /// Only formats the media store accepts, so the file can become an asset.
    pub fn local_path_for_public_url(&self, url: &str) -> Option<PathBuf> {
        self.cache_file(url, false)
    }

    /// [`Self::local_path_for_public_url`] plus formats the cache only
    /// displays (AVIF, SVG): what the image-cache route serves.
    pub fn display_path_for_public_url(&self, url: &str) -> Option<PathBuf> {
        self.cache_file(url, true)
    }

    fn cache_file(&self, url: &str, display: bool) -> Option<PathBuf> {
        let path = image_cache_path(url)?;
        let rest = path.strip_prefix("/api/phantasi/image-cache/")?;
        let (subdir, file) = rest.split_once('/')?;
        if file.contains('/') || file.contains('\\') || file.contains("..") {
            return None;
        }
        let (stem, ext) = file.rsplit_once('.')?;
        if subdir.len() != 2 || !subdir.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        if stem.len() != 64 || !stem.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let ext = ext.to_ascii_lowercase();
        let importable = matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp");
        if !importable && !(display && matches!(ext.as_str(), "avif" | "svg")) {
            return None;
        }
        let stem = stem.to_ascii_lowercase();
        if !stem.starts_with(&subdir.to_ascii_lowercase()) {
            return None;
        }
        Some(self.get_cache_path(&stem, &ext))
    }

    pub async fn read_local_public_url(&self, url: &str) -> Result<(Vec<u8>, String), String> {
        let path = self
            .local_path_for_public_url(url)
            .ok_or_else(|| "imageUrl must be a local /api/phantasi/image-cache path".to_string())?;
        let bytes = fs::read(&path)
            .await
            .map_err(|_| "cached image not found".to_string())?;
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_SIZE {
            return Err("cached image is empty or too large".to_string());
        }
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => "application/octet-stream",
        };
        Ok((bytes, mime.to_string()))
    }

    /// 把 http(s) 外链下载成本地 `/api/phantasi/image-cache/...`。
    ///
    /// 空串返回 `None`。已是缓存地址、非 http(s)、或 URL 里带了用户信息时原样返回。
    /// 下载失败保留原地址。日志只记失败原因，不记 URL：查询串里常有签名。
    pub async fn process_image_url(&self, url: Option<&str>) -> Option<String> {
        let url = url?.trim();
        if url.is_empty() {
            return None;
        }
        if !should_cache_remote_image(url) {
            return Some(url.to_string());
        }
        match self.cache_image(url).await {
            Ok(cached_url) => Some(cached_url),
            Err(error) => {
                tracing::warn!(error = %error, "image cache missed; keeping original url");
                Some(url.to_string())
            }
        }
    }
}

/// 封面和正文图片共用：只有公网 http(s) 才值得去拉。
/// 用户信息留在原地址上，避免把口令交给缓存请求。
pub(crate) fn should_cache_remote_image(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    !parsed.path().starts_with("/api/phantasi/image-cache/")
}

fn image_cache_path(url: &str) -> Option<&str> {
    let without_query = url.split('?').next().unwrap_or(url);
    let start = without_query.find("/api/phantasi/image-cache/")?;
    Some(&without_query[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_avatars_cache_name_cannot_be_worked_out_from_its_url() {
        let root = std::env::temp_dir().join(format!("avatar-cache-{}", Uuid::new_v4()));
        let cache = ImageCacheService::at(root.clone());
        let url = "https://avatars.githubusercontent.com/u/1?v=4";
        let name = ImageCacheService::avatar_cache_filename(url);
        assert_ne!(name, ImageCacheService::generate_cache_filename(url));

        let path = cache.get_cache_path(&name, "png");
        fs::create_dir_all(path.parent().unwrap()).await.unwrap();
        fs::write(&path, b"picture").await.unwrap();

        // Served from the cache, under a name the routes accept.
        let address = cache.cache_avatar(url).await.unwrap();
        assert!(address.ends_with(&format!("/{name}.png")), "{address}");
        assert_eq!(cache.display_path_for_public_url(&address), Some(path));
        // Whoever has the URL finds nothing under its plain digest.
        assert_eq!(cache.get_cached_url(url).await, None);
        let _ = fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn an_avatar_cached_under_its_old_name_is_kept() {
        let root = std::env::temp_dir().join(format!("avatar-cache-{}", Uuid::new_v4()));
        let cache = ImageCacheService::at(root.clone());
        // Refused before any request, so only the earlier file can answer.
        let url = "http://127.0.0.1/gone.png";
        let old = cache.get_cache_path(&ImageCacheService::generate_cache_filename(url), "webp");
        fs::create_dir_all(old.parent().unwrap()).await.unwrap();
        fs::write(&old, b"picture").await.unwrap();

        let address = cache.cache_avatar(url).await.unwrap();
        let name = ImageCacheService::avatar_cache_filename(url);
        assert!(address.ends_with(&format!("/{name}.webp")), "{address}");
        let kept = cache.display_path_for_public_url(&address).unwrap();
        assert_eq!(fs::read(kept).await.unwrap(), b"picture");
        assert!(old.exists(), "an article may still cite the old name");
        let _ = fs::remove_dir_all(root).await;
    }

    #[test]
    fn test_generate_cache_filename() {
        let url1 = "https://example.com/image1.jpg";
        let url2 = "https://example.com/image2.jpg";

        let hash1 = ImageCacheService::generate_cache_filename(url1);
        let hash2 = ImageCacheService::generate_cache_filename(url2);

        assert_ne!(hash1, hash2);
        assert_eq!(hash1.len(), 64); // SHA256 hex = 64 chars
    }

    #[test]
    fn local_path_only_accepts_site_image_cache_urls() {
        let service = ImageCacheService::new();
        let hash = "a".repeat(64);
        let ok = format!("https://example.com/api/phantasi/image-cache/aa/{hash}.png");
        assert!(service.local_path_for_public_url(&ok).is_some());
        assert!(
            service
                .local_path_for_public_url("https://evil.example/secret.png")
                .is_none()
        );
        assert!(
            service
                .local_path_for_public_url(&format!("/api/phantasi/image-cache/ab/{hash}.png"))
                .is_none()
        );
        assert!(
            service
                .local_path_for_public_url("/api/phantasi/image-cache/aa/../passwd.png")
                .is_none()
        );
    }

    #[test]
    fn cache_io_error_names_cause_without_os_dump() {
        let denied = cache_io_error(
            "Failed to write cache file",
            std::io::Error::new(ErrorKind::PermissionDenied, "denied (os error 13)"),
        );
        assert_eq!(
            denied,
            "Failed to write cache file: storage is not writable"
        );
        assert!(!denied.contains("os error"));
        let full = cache_io_error(
            "Failed to write cache file",
            std::io::Error::new(ErrorKind::StorageFull, "No space left on device"),
        );
        assert_eq!(full, "Failed to write cache file: not enough disk space");
    }

    #[test]
    fn remote_http_images_are_cache_candidates() {
        assert!(should_cache_remote_image("https://cdn.example/a.jpg"));
        assert!(should_cache_remote_image(
            "https://prod-files-secure.s3.us-west-2.amazonaws.com/x.jpg?X-Amz-Signature=1"
        ));
        assert!(!should_cache_remote_image(""));
        assert!(!should_cache_remote_image("data:image/png;base64,aaaa"));
        assert!(!should_cache_remote_image("javascript:alert(1)"));
        assert!(!should_cache_remote_image(
            "/api/phantasi/image-cache/aa/bbbb.png"
        ));
        assert!(!should_cache_remote_image(
            "https://cdn.example/api/phantasi/image-cache/aa/bbbb.png"
        ));
        assert!(!should_cache_remote_image(
            "https://user:secret@cdn.example/a.jpg"
        ));
    }

    #[test]
    fn cache_image_does_not_touch_media_catalog() {
        let src = include_str!("image_cache.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(
            !prod.contains("media_catalog"),
            "cache_image 是外链缓存，不能写进媒体目录"
        );
    }
}
