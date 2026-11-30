//! Cached drawings and decompositions, keyed by the portrait and providers.

use std::path::PathBuf;

use sha2::{Digest, Sha256};

use super::turn_prompts;
use crate::services::{image_generation, rig_jobs::Storage, see_through};

/// Bump when what a cached picture or decomposition means changes.
pub(super) const CACHE_VERSION: &str = "turn-keyforms-cache-v1";

/// The cache versions this build reads: a job started under another one
/// cannot be taken up again by it (`launch::resume`). When `CACHE_VERSION`
/// is bumped, each earlier version is either kept here or listed in
/// `CACHE_VERSIONS_DROPPED` (a test holds every one to that choice).
pub(super) const CACHE_VERSIONS_READ: &[&str] = &[CACHE_VERSION];

/// Earlier cache versions this build no longer reads: a job started under
/// one ends as it is taken up again.
pub(super) const CACHE_VERSIONS_DROPPED: &[&str] = &[];

/// The only cache version there was before a job's spec kept its own
/// (`launch::RunSpec::cache_version`).
pub(super) const FIRST_CACHE_VERSION: &str = "turn-keyforms-cache-v1";

/// The canvas and decomposition options a cache key is made with, as this
/// build makes them: kept in a job's spec, and a job started with others is
/// not taken up again by it.
pub(super) fn decompose_key() -> (String, String) {
    (
        see_through::CANVAS.to_owned(),
        options_key(&see_through::DecomposeOptions::default()),
    )
}

/// The part of a cache key, and of a job's spec, that `options` make.
fn options_key(options: &see_through::DecomposeOptions) -> String {
    format!(
        "{}/{}/{}",
        options.resolution, options.seed, options.split_arms_and_legs
    )
}

/// The cache version a key is made under: in a run taken up again, the one
/// its job started with (`live::pinned`); otherwise this build's.
fn cache_version() -> String {
    super::live::pinned().map_or_else(
        || CACHE_VERSION.to_owned(),
        |pinned| pinned.cache_version.clone(),
    )
}
/// Masters whose pictures and decompositions are kept; older ones are removed.
pub(super) const CACHE_KEEP: usize = 4;

/// The four turned drawings and five decompositions made for one master, on disk.
pub(super) struct TurnCache {
    dir: PathBuf,
}

impl TurnCache {
    /// Keyed by everything that decides them: the master's pixels, how the
    /// drawings are asked for, and where and how they are decomposed; kept
    /// in the job's owner's storage.
    pub(super) fn for_master(
        storage: &Storage,
        reference: &[u8],
        generation: &image_generation::ImageGenerationConfig,
        space: &str,
        options: see_through::DecomposeOptions,
    ) -> Self {
        Self::in_root(cache_root(storage), reference, generation, space, options)
    }

    fn in_root(
        root: PathBuf,
        reference: &[u8],
        generation: &image_generation::ImageGenerationConfig,
        space: &str,
        options: see_through::DecomposeOptions,
    ) -> Self {
        let version = cache_version();
        let mut hasher = Sha256::new();
        for part in [
            version.as_str(),
            &generation.provider,
            &generation.model,
            space,
            see_through::CANVAS,
            &options_key(&options),
        ]
        .into_iter()
        .chain(turn_prompts().iter().map(String::as_str))
        {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
        hasher.update(reference);
        let key = hex::encode(hasher.finalize());
        Self {
            dir: root.join(&key[..32]),
        }
    }

    /// A cache of its own in a scratch directory, for tests of what is kept in one.
    #[cfg(test)]
    pub(super) fn scratch() -> Self {
        Self {
            dir: std::env::temp_dir()
                .join(format!("turn-cache-test-{}", uuid::Uuid::new_v4().simple())),
        }
    }

    #[cfg(test)]
    pub(super) fn remove(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// Marks the master as just used, so pruning keeps it even when nothing new is written.
    pub(super) async fn touch(&self) {
        self.write("last-used", crate::clock::now().to_rfc3339().as_bytes())
            .await;
    }

    pub(super) async fn read(&self, name: &str) -> Option<Vec<u8>> {
        tokio::fs::read(self.dir.join(name))
            .await
            .ok()
            .filter(|bytes| !bytes.is_empty())
    }

    /// Written whole or not at all; a cache that cannot be written only costs a redo.
    pub(super) async fn write(&self, name: &str, bytes: &[u8]) {
        let result = async {
            tokio::fs::create_dir_all(&self.dir).await?;
            let partial = self.dir.join(format!(".{name}.partial"));
            tokio::fs::write(&partial, bytes).await?;
            tokio::fs::rename(&partial, self.dir.join(name)).await
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, dir = %self.dir.display(), name, "turn keyforms cache write failed");
        }
    }
}

/// Where an owner's cached drawings and decompositions are kept.
pub(super) fn cache_root(storage: &Storage) -> PathBuf {
    storage.root().join("turn-keyforms")
}

/// Keeps the masters touched last; a master in use is touched as it is read or written.
pub(super) async fn prune_cache(root: PathBuf, keep: usize) {
    let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
        return;
    };
    let mut dirs = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Ok(meta) = entry.metadata().await
            && meta.is_dir()
        {
            dirs.push((meta.modified().ok(), entry.file_name()));
        }
    }
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, dir) in dirs.into_iter().skip(keep) {
        let dir = dir.to_string_lossy();
        if let Err(error) = crate::services::rig_jobs::remove_within(&root, &[&dir]).await {
            tracing::warn!(%error, dir = %dir, "turn keyforms cache prune failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn generation(model: &str) -> image_generation::ImageGenerationConfig {
        image_generation::ImageGenerationConfig {
            provider: "openai".into(),
            model: model.into(),
            api_key: "secret".into(),
            base_url: String::new(),
        }
    }

    #[tokio::test]
    async fn a_master_keeps_its_drawings_and_decompositions_across_jobs() {
        let root = scratch_dir();
        let options = see_through::DecomposeOptions::default();
        let cache = TurnCache::in_root(root.clone(), b"master", &generation("m"), "a/b", options);
        assert!(cache.read("turned-0.png").await.is_none());
        cache.write("turned-0.png", b"png").await;
        // The same master, asked for the same way, finds it; another master, model or Space does not.
        let again = TurnCache::in_root(root.clone(), b"master", &generation("m"), "a/b", options);
        assert_eq!(
            again.read("turned-0.png").await.as_deref(),
            Some(&b"png"[..])
        );
        for other in [
            TurnCache::in_root(root.clone(), b"other", &generation("m"), "a/b", options),
            TurnCache::in_root(root.clone(), b"master", &generation("n"), "a/b", options),
            TurnCache::in_root(root.clone(), b"master", &generation("m"), "a/c", options),
        ] {
            assert!(other.read("turned-0.png").await.is_none());
        }
        // The key never carries the provider's secret.
        assert!(!cache.dir.to_string_lossy().contains("secret"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// The site's cache is `merope/turn-keyforms` under the data directory,
    /// keyed by `SITE_KEY` for this master, providers and Space.
    #[test]
    fn every_earlier_cache_version_is_either_still_read_or_dropped_on_purpose() {
        let (name, number) = CACHE_VERSION.rsplit_once("-v").expect("a numbered version");
        let current: u32 = number.parse().expect("a numbered version");
        assert_eq!(FIRST_CACHE_VERSION, format!("{name}-v1"));
        assert!(CACHE_VERSIONS_READ.contains(&CACHE_VERSION));
        assert!(!CACHE_VERSIONS_DROPPED.contains(&CACHE_VERSION));
        // A bump names what becomes of the version before it: read still, or dropped.
        for n in 1..current {
            let earlier = format!("{name}-v{n}");
            let read = CACHE_VERSIONS_READ.contains(&earlier.as_str());
            let dropped = CACHE_VERSIONS_DROPPED.contains(&earlier.as_str());
            assert!(
                read != dropped,
                "{earlier}: list it in CACHE_VERSIONS_READ or CACHE_VERSIONS_DROPPED, not both or neither"
            );
        }
        // And neither list names a version there never was.
        for listed in CACHE_VERSIONS_READ.iter().chain(CACHE_VERSIONS_DROPPED) {
            let n: u32 = listed
                .strip_prefix(&format!("{name}-v"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(u32::MAX);
            assert!(n <= current, "{listed} is not a version of {name}");
        }
    }

    #[test]
    fn the_sites_cache_is_under_the_data_directory_by_its_key() {
        let options = see_through::DecomposeOptions::default();
        let data = &crate::services::data_paths::paths().root;
        let cache = TurnCache::for_master(
            &Storage::site_under(data),
            b"master",
            &generation("m"),
            "a/b",
            options,
        );
        assert_eq!(cache.dir, data.join("merope/turn-keyforms").join(SITE_KEY));
    }

    /// The key of `b"master"` drawn by `openai`/`m` and decomposed on `a/b`.
    const SITE_KEY: &str = "ddb0d52168cc84eecf6f5838a67e493b";

    #[tokio::test]
    async fn pruning_keeps_the_masters_used_last() {
        let root = scratch_dir();
        let options = see_through::DecomposeOptions::default();
        let caches: Vec<_> = (0..3u8)
            .map(|n| TurnCache::in_root(root.clone(), &[n], &generation("m"), "a/b", options))
            .collect();
        for cache in &caches {
            cache.touch().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        caches[0].touch().await;
        prune_cache(root.clone(), 2).await;
        assert!(caches[0].dir.exists());
        assert!(!caches[1].dir.exists());
        assert!(caches[2].dir.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    fn scratch_dir() -> PathBuf {
        std::env::temp_dir().join(format!("turn-cache-test-{}", uuid::Uuid::new_v4().simple()))
    }
}
