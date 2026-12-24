//! LRU icon cache serving the WebView `nexasset://icon/…` route.
//!
//! Each entry is keyed by file path and stores PNG-encoded bytes
//! (decoded from `.ico` or `.png` on first access). No Iced dependency.
//!
//! A memory miss consults the optional [`IconDiskCache`] before shell
//! extraction. Disk entries are validated against a [`Fingerprint`] of the
//! source (size + mtime, `.lnk` target, package install directory), and
//! memory entries are re-validated by the prefetch thread, so an icon whose
//! source changed is re-extracted rather than shown stale.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lru::LruCache;

use crate::overlay::icon_disk_cache::{Fingerprint, IconDiskCache};

#[cfg(test)]
use crate::overlay::model::OverlayRow;

const DEFAULT_MAX_ENTRIES: usize = 128;
const DEFAULT_IDLE_TRIM_MS: u32 = 90_000;

/// Target square canvas size for normalized icons. The overlay renders row
/// icons at 24 px (36 px in grid view), so 128 px was shipping 11-23 KB of
/// base64 per app row - ~380 KB per keystroke for a full list - and the
/// WebView then decoded 16384 px per icon on its main thread. 64 px still
/// covers a 36 px slot at 1.75x scaling at a quarter of the pixels.
const TARGET_ICON_SIZE: u32 = 64;
/// Extraction request size for IShellItemImageFactory and
/// PrivateExtractIconsW (primary high-res paths). 256px is the Windows
/// jumbo icon size; larger sources are downscaled with Lanczos while
/// native smaller sources are kept native-sized to avoid blur.
const EXTRACT_ICON_SIZE: i32 = 256;

/// Bump when normalized pixels or target dimensions change. Version 5
/// invalidates PNGs whose transparent RGB was mixed into translucent edges.
const ICON_NORMALIZATION_VERSION: u8 = 6;
/// How long a memory entry is trusted before the prefetch thread re-stats
/// its source. Keeps per-keystroke prefetch from re-reading every `.lnk`.
const REVALIDATE_INTERVAL: Duration = Duration::from_secs(2);

/// How long a path that produced no icon is left alone when its source cannot
/// be fingerprinted (a deleted target, an unreadable network path). Without
/// this, every result push re-ran the whole extraction chain — several shell
/// calls and a package lookup — for a row that will never produce an icon.
const NO_ICON_RETRY: Duration = Duration::from_secs(60);
/// Disk budget per in-memory entry, so the disk tier scales with the
/// memory target (clamped by `IconDiskCache` to 8–32 MiB).
const DISK_BYTES_PER_MEMORY_ENTRY: u64 = 64 * 1024;

/// The normalized icon canvas size, exposed so other modules' tests assert
/// against the constant instead of a hardcoded 128.
pub(crate) fn target_icon_size() -> u32 {
    TARGET_ICON_SIZE
}

/// A family's install folders, or the fact that it has none for this user.
///
/// A miss is remembered as an empty list. Before this, `remember_package_dirs`
/// returned early on an empty result, so a family that resolves nowhere was
/// re-resolved on every call - and up to three calls per cold icon in one batch
/// reach `resolve_package_dirs`. Remembering the miss costs one native lookup per
/// window instead of one per keystroke (CIQ-259).
#[derive(Clone)]
struct PackageDirs {
    dirs: Vec<PathBuf>,
    resolved_at: Instant,
}

/// How long a remembered miss stands before the family is looked up again. Long
/// enough that typing is never charged for it, short enough that an app installed
/// while Nex runs appears within a session without a restart. A resolved family
/// does not wait for this: its folders are checked on every read (a Store update
/// changes the versioned folder name), and the entry is dropped when they stop
/// existing.
const PACKAGE_MISS_TTL: Duration = Duration::from_secs(10 * 60);

static PACKAGE_DIR_CACHE: OnceLock<Mutex<HashMap<String, PackageDirs>>> = OnceLock::new();

fn cache_key(path: &str) -> PathBuf {
    PathBuf::from(format!("v{}|{}", ICON_NORMALIZATION_VERSION, path))
}

pub struct IconCache {
    inner: Mutex<Inner>,
    disk: Option<IconDiskCache>,
}

/// Which surface tone an icon is being drawn on. `Dark` is the white/default
/// glyph for dark surfaces and adaptive dark Glass ink; `Light` is the black
/// glyph variant supplied by theme-aware apps such as ChatGPT.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconVariant {
    Dark,
    Light,
}

type IconPair = (Arc<Vec<u8>>, Option<Arc<Vec<u8>>>);

fn pick_variant(pair: &IconPair, variant: IconVariant) -> Arc<Vec<u8>> {
    match variant {
        IconVariant::Dark => pair.0.clone(),
        IconVariant::Light => pair.1.clone().unwrap_or_else(|| pair.0.clone()),
    }
}

struct Entry {
    bytes: Arc<Vec<u8>>,
    /// Distinct light-surface glyph, when the app ships one.
    light: Option<Arc<Vec<u8>>>,
    /// Source state at decode time; `None` for sources that cannot be
    /// fingerprinted (settings glyphs, virtual shell items).
    fingerprint: Option<Fingerprint>,
    verified_at: Instant,
}

struct Inner {
    png: LruCache<PathBuf, Entry>,
    /// `data:` URIs derived from the PNGs above, keyed identically. The
    /// host pushes a state snapshot on every show and keystroke, and it
    /// used to re-encode every visible icon each time; the URI is stable
    /// for a cache entry, so encode once and keep it next to its source.
    uri: HashMap<(PathBuf, IconVariant), Arc<str>>,
    /// URIs the page already holds, keyed identically. A state push used to
    /// carry every warm icon for the current rows, so typing re-sent ~380 KB
    /// of base64 per keystroke for icons the WebView had already decoded.
    /// Entries are compared by `Arc` identity, so a re-decoded icon (source
    /// changed) is not mistaken for one already delivered.
    sent: HashMap<(PathBuf, IconVariant), Arc<str>>,
    last_touch: HashMap<PathBuf, Instant>,
    /// Paths whose extraction produced nothing, with the source state at the
    /// time. A hit suppresses another attempt: while the fingerprint is
    /// unchanged, or for `no_icon_retry` when there was nothing to fingerprint.
    /// Memory only — a failure is a property of this session's shell state, not
    /// something worth persisting.
    failed: HashMap<PathBuf, (Option<Fingerprint>, Instant)>,
    max_entries: NonZeroUsize,
    idle_trim: Duration,
    no_icon_retry: Duration,
    /// Bumped whenever a decoded entry leaves the LRU (eviction, trim,
    /// revalidation, clear). The GPUI panel keeps its own `gpui::Image` per
    /// icon and compares this to know when to drop the ones the cache let go,
    /// so it follows the same retention as the page (CIQ-360).
    removals: u64,
}

impl Inner {
    fn touch(&mut self, key: PathBuf) {
        self.last_touch.insert(key, Instant::now());
    }

    /// Remove bookkeeping for keys the LRU no longer holds. Called after
    /// put()/pop() to prevent unbounded growth when LRU eviction removes
    /// entries the side maps still reference.
    fn clean_orphans(&mut self) {
        if self.last_touch.len() > self.png.cap().get() {
            self.last_touch.retain(|k, _| self.png.contains(k));
        }
        if self.uri.len() > self.png.len() {
            self.uri.retain(|(k, _), _| self.png.contains(k));
        }
    }
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES, DEFAULT_IDLE_TRIM_MS)
    }
}

impl IconCache {
    pub(crate) fn new(max_entries: usize, idle_trim_ms: u32) -> Self {
        let max_entries = NonZeroUsize::new(max_entries.max(1)).unwrap();
        Self {
            inner: Mutex::new(Inner {
                png: LruCache::new(max_entries),
                uri: HashMap::new(),
                sent: HashMap::new(),
                last_touch: HashMap::new(),
                failed: HashMap::new(),
                max_entries,
                idle_trim: Duration::from_millis(idle_trim_ms as u64),
                no_icon_retry: NO_ICON_RETRY,
                removals: 0,
            }),
            disk: None,
        }
    }

    /// Back the memory LRU with the persistent store under the app data
    /// directory (`icon-cache/v<normalization version>`).
    pub(crate) fn with_default_disk_cache(self) -> Self {
        self.with_disk_cache_at(&crate::config::stable_app_data_dir().join("icon-cache"))
    }

    fn with_disk_cache_at(mut self, root: &std::path::Path) -> Self {
        let max_entries = self.inner.lock().map(|i| i.max_entries.get()).unwrap_or(DEFAULT_MAX_ENTRIES);
        self.disk = Some(IconDiskCache::new(
            root,
            &format!("v{ICON_NORMALIZATION_VERSION}"),
            disk_budget_for(max_entries),
        ));
        self
    }

    /// Decode `path` (.ico/.png) and return the default (dark-surface) PNG
    /// bytes for the WebView `nexasset://icon/...` route. The cache key includes
    /// the normalization version so algorithm changes invalidate old entries.
    pub fn png_bytes(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        self.ensure_pair(path).map(|(dark, _)| dark)
    }

    /// PNG bytes for an explicit surface tone. Apps with paired theme-aware
    /// assets return their light-surface glyph when `variant` is `Light`;
    /// everything else falls back to the default icon.
    pub(crate) fn png_bytes_variant(
        &self,
        path: &str,
        variant: IconVariant,
    ) -> Option<Arc<Vec<u8>>> {
        self.ensure_pair(path).map(|pair| pick_variant(&pair, variant))
    }

    fn ensure_pair(&self, path: &str) -> Option<IconPair> {
        if path.is_empty() {
            return None;
        }
        let key = cache_key(path);
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(entry) = inner.png.get(&key) {
                let pair = (entry.bytes.clone(), entry.light.clone());
                inner.touch(key);
                return Some(pair);
            }
        }
        // A path that already produced nothing is not worth another chain of
        // shell calls. This is the whole fix for the per-keystroke repeat: the
        // prefetch thread used to re-pay it for every visible row, every push.
        if self.failure_is_current(&key, path) {
            return None;
        }
        // Fingerprint before decoding: if the source changes mid-decode the
        // stored fingerprint is the old one, so the next lookup re-extracts.
        let fingerprint = source_fingerprint(path);
        let from_disk = match (&self.disk, fingerprint) {
            (Some(disk), Some(fp)) => disk.load_pair(path, fp),
            _ => None,
        };
        let (dark, light) = match from_disk {
            Some((dark, light)) => (dark, light),
            None => {
                let Some((dark, light)) = decode_png_pair(&PathBuf::from(path)) else {
                    self.record_failure(&key, fingerprint);
                    return None;
                };
                if let (Some(disk), Some(fp)) = (&self.disk, fingerprint) {
                    disk.store_pair(path, fp, &dark, light.as_deref());
                }
                (dark, light)
            }
        };
        let dark = Arc::new(dark);
        let light = light.map(Arc::new);
        if let Ok(mut inner) = self.inner.lock() {
            inner.failed.remove(&key);
            let evicted = inner.png.push(
                key.clone(),
                Entry {
                    bytes: dark.clone(),
                    light: light.clone(),
                    fingerprint,
                    verified_at: Instant::now(),
                },
            );
            // GPUI must release both evictions and a replaced image under
            // the same key (for example when two background loads raced).
            if evicted.is_some() {
                inner.removals += 1;
            }
            inner.uri.remove(&(key.clone(), IconVariant::Dark));
            inner.uri.remove(&(key.clone(), IconVariant::Light));
            inner.touch(key);
            inner.clean_orphans();
        }
        Some((dark, light))
    }

    /// True when a memory entry for `path` exists and its source has not
    /// changed since it was decoded. A changed (or deleted) source evicts
    /// the entry so the caller re-decodes; the disk entry is rejected by
    /// its fingerprint on that same path. Runs on the prefetch thread.
    pub(crate) fn has_fresh(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        let key = cache_key(path);
        // A path that produced no icon is not cold: retrying it costs the whole
        // extraction chain and returns nothing, which is exactly what used to
        // happen on every push for every permanently failing row.
        if self.failure_is_current(&key, path) {
            return true;
        }
        let recorded = {
            let Ok(mut inner) = self.inner.lock() else { return false };
            let Some(entry) = inner.png.get(&key) else { return false };
            match entry.fingerprint {
                Some(fp) if entry.verified_at.elapsed() >= REVALIDATE_INTERVAL => fp,
                _ => {
                    inner.touch(key);
                    return true;
                }
            }
        };
        let current = source_fingerprint(path);
        let Ok(mut inner) = self.inner.lock() else { return false };
        if current == Some(recorded) {
            if let Some(entry) = inner.png.get_mut(&key) {
                entry.verified_at = Instant::now();
            }
            inner.touch(key);
            return true;
        }
        if inner.png.pop(&key).is_some() {
            inner.removals += 1;
        }
        inner.uri.remove(&(key.clone(), IconVariant::Dark));
        inner.uri.remove(&(key, IconVariant::Light));
        inner.last_touch.remove(&cache_key(path));
        false
    }

    /// Same as `png_bytes` but never blocks — returns `None` if the
    /// icon has not been decoded yet. The versioned key mirrors `png_bytes`.
    pub fn png_bytes_cached(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        self.png_pair_cached(path).map(|(dark, _)| dark)
    }

    pub(crate) fn png_pair_cached(&self, path: &str) -> Option<IconPair> {
        if path.is_empty() {
            return None;
        }
        let key = cache_key(path);
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.png.get(&key)?;
        let pair = (entry.bytes.clone(), entry.light.clone());
        inner.touch(key);
        Some(pair)
    }

    pub(crate) fn png_bytes_cached_variant(
        &self,
        path: &str,
        variant: IconVariant,
    ) -> Option<Arc<Vec<u8>>> {
        self.png_pair_cached(path)
            .map(|pair| pick_variant(&pair, variant))
    }

    /// `data:image/png;base64,…` for `path`, encoded once per cache entry.
    ///
    /// Non-blocking like `png_bytes_cached`: an icon that has not been
    /// decoded yet is missing from this push and arrives with a later
    /// `ApplyIcons`. The encoding used to run on the host thread for every
    /// visible icon on every state push, which made each show pay for the
    /// same 48 base64 strings again.
    pub fn data_uri_cached(&self, path: &str) -> Option<Arc<str>> {
        self.data_uri_cached_variant(path, IconVariant::Dark)
    }

    pub(crate) fn data_uri_cached_variant(
        &self,
        path: &str,
        variant: IconVariant,
    ) -> Option<Arc<str>> {
        let (uri, _) = self.uri_inner(path, variant)?;
        Some(uri)
    }

    /// Like `data_uri_cached`, but only returns the URI when the page does not
    /// already hold this exact icon, and records it as sent.
    ///
    /// This is what a state push must use: without it every keystroke re-sent
    /// every warm icon for the visible rows (~380 KB of base64 with 128 px
    /// icons), and the WebView paid to parse and re-decode icons it had. The
    /// page keeps its own `iconCache`, so a repeat adds nothing.
    pub fn data_uri_unsent(&self, path: &str) -> Option<Arc<str>> {
        self.data_uri_unsent_variant(path, IconVariant::Dark)
    }

    pub(crate) fn data_uri_unsent_variant(
        &self,
        path: &str,
        variant: IconVariant,
    ) -> Option<Arc<str>> {
        let (uri, key) = self.uri_inner(path, variant)?;
        let mut inner = self.inner.lock().ok()?;
        if inner
            .sent
            .get(&key)
            .is_some_and(|sent| Arc::ptr_eq(sent, &uri))
        {
            return None;
        }
        if inner.sent.len() > inner.max_entries.get() * 4 {
            // Bounded: a long session with thousands of distinct paths would
            // otherwise pin every delivered string. Clearing costs the page one
            // full resend, which it tolerates.
            inner.sent.clear();
        }
        inner.sent.insert(key, uri.clone());
        Some(uri)
    }

    /// Forget what the page holds. Called when a WebView is rebuilt: the new
    /// page starts with an empty `iconCache` and needs everything again.
    pub(crate) fn clear_sent(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.sent.clear();
        }
    }

    fn uri_inner(&self, path: &str, variant: IconVariant) -> Option<(Arc<str>, (PathBuf, IconVariant))> {
        if path.is_empty() {
            return None;
        }
        let key = (cache_key(path), variant);
        {
            let mut inner = self.inner.lock().ok()?;
            if let Some(uri) = inner.uri.get(&key).cloned() {
                inner.touch(key.0.clone());
                return Some((uri, key));
            }
        }
        let bytes = self.png_bytes_cached_variant(path, variant)?;
        let uri: Arc<str> = Arc::from(data_uri(&bytes));
        if let Ok(mut inner) = self.inner.lock() {
            inner.uri.insert(key.clone(), uri.clone());
            inner.touch(key.0.clone());
            inner.clean_orphans();
        }
        Some((uri, key))
    }

    pub(crate) fn trim_unused(&self) -> usize {
        let mut inner = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return 0,
        };
        let cutoff = Instant::now()
            .checked_sub(inner.idle_trim)
            .unwrap_or_else(|| Instant::now());
        // Remove any stale entries from both the LRU and the touch map.
        // Also clean up touch entries that were left behind by LRU eviction.
        let stale: Vec<PathBuf> = inner
            .last_touch
            .iter()
            .filter_map(|(k, t)| {
                let expired = *t < cutoff;
                let evicted = !inner.png.contains(k);
                (expired || evicted).then(|| k.clone())
            })
            .collect();
        let mut popped = 0;
        for k in &stale {
            if inner.png.pop(k).is_some() {
                popped += 1;
            }
            inner.uri.remove(&(k.clone(), IconVariant::Dark));
            inner.uri.remove(&(k.clone(), IconVariant::Light));
            inner.last_touch.remove(k);
        }
        if popped > 0 {
            inner.removals += 1;
        }
        stale.len()
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            if !inner.png.is_empty() {
                inner.removals += 1;
            }
            inner.png.clear();
            inner.uri.clear();
            inner.last_touch.clear();
            inner.failed.clear();
        }
    }

    /// Is a recorded failure still the last word for this path?
    ///
    /// A fingerprinted source stays suppressed until the source changes: the
    /// same unchanged file cannot start producing an icon on its own. With
    /// nothing to fingerprint (a deleted or unreachable path) the only honest
    /// rule is a short window, because the path may become valid at any moment.
    ///
    /// The stat is paid only for a path that has already failed, so a warm
    /// result set pays nothing for this.
    fn failure_is_current(&self, key: &PathBuf, path: &str) -> bool {
        let (recorded, window) = match self.inner.lock() {
            Ok(inner) => (inner.failed.get(key).copied(), inner.no_icon_retry),
            Err(_) => return false,
        };
        // The lock is released here: fingerprinting can stat a slow or
        // unreachable path and must not be paid with the cache locked.
        match recorded {
            Some((Some(recorded_fp), _)) => source_fingerprint(path) == Some(recorded_fp),
            Some((None, at)) => at.elapsed() < window,
            None => false,
        }
    }

    /// Remember that `key` produced no icon, bounded like the other side maps.
    fn record_failure(&self, key: &PathBuf, fingerprint: Option<Fingerprint>) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.failed.len() >= inner.max_entries.get().saturating_mul(4) {
            inner.failed.clear();
        }
        inner.failed.insert(key.clone(), (fingerprint, Instant::now()));
    }

    /// Test-only: shorten the window so expiry can be asserted without waiting
    /// a minute.
    #[cfg(test)]
    fn with_no_icon_retry(mut self, window: Duration) -> Self {
        if let Ok(mut inner) = self.inner.lock() {
            inner.no_icon_retry = window;
        }
        self
    }

    /// Drop memory and disk tiers. Safe while the prefetch thread runs:
    /// in-flight lookups just miss and re-extract. Returns
    /// `(memory_entries, disk_entries)` removed.
    pub(crate) fn clear_all(&self) -> (usize, usize) {
        let memory = self.len();
        self.clear();
        let disk = self.disk.as_ref().map(IconDiskCache::clear).unwrap_or(0);
        (memory, disk)
    }

    /// Warm-release that keeps the `keep` most-recently-used entries
    /// (top hits / Quick Launch repaint instantly) and drops the rest.
    /// Bounded: at most `keep` PNGs (~4 KiB each) survive idle.
    pub(crate) fn retain_recent(&self, keep: usize) {
        if let Ok(mut inner) = self.inner.lock() {
            let before = inner.png.len();
            while inner.png.len() > keep {
                if inner.png.pop_lru().is_none() {
                    break;
                }
            }
            if inner.png.len() < before {
                inner.removals += 1;
            }
            inner.clean_orphans();
        }
    }

    /// Changes whenever a decoded entry has left the memory LRU. Cheap to
    /// poll; the GPUI panel prunes its own images when it moves (CIQ-360).
    #[cfg(feature = "gpui-panel")]
    pub(crate) fn removal_epoch(&self) -> u64 {
        self.inner.lock().map(|inner| inner.removals).unwrap_or(0)
    }

    /// Read the current bytes without refreshing LRU order.
    #[cfg(feature = "gpui-panel")]
    pub(crate) fn peek_png_bytes(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        self.peek_png_pair(path).map(|(dark, _)| dark)
    }

    pub(crate) fn peek_png_pair(&self, path: &str) -> Option<IconPair> {
        if path.is_empty() {
            return None;
        }
        self.inner
            .lock()
            .ok()?
            .png
            .peek(&cache_key(path))
            .map(|entry| (entry.bytes.clone(), entry.light.clone()))
    }

    /// Whether the memory LRU still holds `path`. Unlike `png_bytes_cached`
    /// it does not count as a use, so a retention check never keeps an icon
    /// alive on its own.
    #[cfg(all(feature = "gpui-panel", test))]
    pub(crate) fn holds(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        self.inner
            .lock()
            .map(|inner| inner.png.contains(&cache_key(path)))
            .unwrap_or(false)
    }

    /// Resolve cache misses for the GPUI panel on one of its background
    /// executor threads (CIQ-360): memory, then the fingerprinted disk cache,
    /// then a decode, the same chain as `png_bytes`. Never call it on the
    /// GPUI foreground.
    ///
    /// The executor lends pool threads, so COM is entered for the batch and
    /// left again before the thread goes back, instead of the prefetch
    /// worker's once-per-thread initialisation.
    #[cfg(feature = "gpui-panel")]
    pub(crate) fn load_batch_off_thread(
        &self,
        paths: &[String],
    ) -> Vec<(String, Option<Arc<Vec<u8>>>)> {
        let _com = ScopedCom::enter();
        paths
            .iter()
            .map(|path| (path.clone(), self.png_bytes(path)))
            .collect()
    }

    #[cfg(feature = "gpui-panel")]
    pub(crate) fn load_batch_pairs_off_thread(
        &self,
        paths: &[String],
    ) -> Vec<(String, Option<IconPair>)> {
        let _com = ScopedCom::enter();
        paths
            .iter()
            .map(|path| (path.clone(), self.ensure_pair(path)))
            .collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.inner
            .lock()
            .map(|i| i.png.len())
            .unwrap_or(0)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reconfigure cache limits from runtime config values.
    /// `max_entries` is derived from `active_memory_target_mb`.
    /// `trim_ms` comes directly from `idle_cache_trim_ms`.
    pub(crate) fn reconfigure(&self, max_entries: usize, trim_ms: u32) {
        let mut inner = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let new_max = NonZeroUsize::new(max_entries.max(1)).unwrap();
        inner.max_entries = new_max;
        inner.idle_trim = Duration::from_millis(trim_ms as u64);
        if inner.png.cap().get() != new_max.get() {
            let before = inner.png.len();
            inner.png.resize(new_max);
            if inner.png.len() < before {
                inner.removals += 1;
            }
            inner.clean_orphans();
        }
        drop(inner);
        if let Some(disk) = &self.disk {
            disk.set_max_bytes(disk_budget_for(new_max.get()));
        }
    }

    /// Compute icon cache capacity from the configured memory target.
    /// Each icon ~4KB. Reserve ~10% of memory target for icons.
    pub(crate) fn icon_cache_capacity_from_memory_target(target_mb: u16) -> usize {
        let budget = (target_mb as usize).saturating_mul(1024 * 1024) / 10;
        (budget / 4096).max(32).min(512)
    }
}

fn disk_budget_for(max_entries: usize) -> u64 {
    (max_entries as u64).saturating_mul(DISK_BYTES_PER_MEMORY_ENTRY)
}

/// Fingerprint of everything on disk that decides `path`'s icon, or `None`
/// when that cannot be determined cheaply (such icons stay memory-only).
///
/// * plain files: size + mtime;
/// * `.lnk`: the shortcut plus its resolved local target;
/// * `.msc`: the console plus `mmc.exe`, which supplies the icon;
/// * `shell:AppsFolder\<family>!App`: the installed package directories
///   (versioned names, so an app update changes them) and their manifests.
fn source_fingerprint(path: &str) -> Option<Fingerprint> {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("ms-settings:") {
        return None;
    }
    let base = Fingerprint::new()
        .mix(&[ICON_NORMALIZATION_VERSION])
        .mix(path.as_bytes());
    if lower.starts_with("shell:") {
        #[cfg(target_os = "windows")]
        if let Some(family) = package_family(path) {
            let dirs = resolve_package_dirs(&family);
            if dirs.is_empty() {
                return None;
            }
            let mut fp = base;
            for dir in &dirs {
                fp = fp
                    .mix(dir.as_os_str().as_encoded_bytes())
                    .mix_optional(&dir.join("AppxManifest.xml"));
            }
            return Some(fp);
        }
        return None;
    }
    let mut fp = base.mix_existing(std::path::Path::new(path))?;
    #[cfg(target_os = "windows")]
    if lower.ends_with(".lnk") {
        if let Some(target) = resolve_lnk_target(path) {
            fp = fp
                .mix(target.as_bytes())
                .mix_optional(std::path::Path::new(&target));
        }
    }
    if lower.ends_with(".msc") {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        fp = fp.mix_optional(&PathBuf::from(format!("{windir}\\System32\\mmc.exe")));
    }
    Some(fp)
}

/// Encode PNG bytes as a `data:image/png;base64,...` URI for inline
/// embedding in JSON. Used because WebView2 custom protocols don't
/// support sub-resource loading for `<img>` tags - the browser
/// silently ignores `nexasset://localhost/icon/...` URLs. See
/// `docs/development/overlay-and-glass.md`.
pub(crate) fn data_uri(bytes: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(22 + bytes.len() * 4 / 3 + 4);
    out.push_str("data:image/png;base64,");
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(CHARS[((n >> 18) & 63) as usize] as char);
        out.push(CHARS[((n >> 12) & 63) as usize] as char);
        if chunk.len() >= 2 {
            out.push(CHARS[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() >= 3 {
            out.push(CHARS[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode an icon file to PNG-encoded bytes.
/// Uses [`ExtractIconExW`](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-extracticonexw)
/// for all file types (`.exe`, `.lnk`, `.ico`, `shell:AppsFolder\…`),
/// which is the only reliable cross-format approach.  Falls back to
/// direct decode for `.png` images (which carry no Windows icon
/// resource).
#[cfg(test)]
thread_local! {
    /// Counts `decode_png` calls on the calling thread so a test can assert that
    /// a repeat push does not pay the extraction chain again. Thread-local: the
    /// suite runs tests in parallel and each one owns its thread.
    static DECODE_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn take_decode_attempts() -> usize {
    DECODE_ATTEMPTS.with(|count| count.replace(0))
}

fn decode_png(path: &PathBuf) -> Option<Vec<u8>> {
    decode_png_pair(path).map(|(dark, _)| dark)
}

fn decode_png_pair(path: &PathBuf) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    #[cfg(test)]
    DECODE_ATTEMPTS.with(|count| count.set(count.get() + 1));
    let path_str = path.to_string_lossy();

    // ms-settings:{uri} — synthetic Settings page icons: render the
    // page's Segoe Fluent glyph instead of extracting a shell icon.
    if let Some(uri) = path_str.strip_prefix("ms-settings:") {
        let png = settings_glyph_png(uri);
        crate::logging::info(&format!(
            "[nex] settings icon: uri={uri} ok={}",
            png.is_some()
        ));
        return png.map(|png| (png, None));
    }

    // .png files don't have embedded Windows icons; decode directly.
    if path_str.to_ascii_lowercase().ends_with(".png") {
        if let Ok(bytes) = std::fs::read(path) {
            return decode_image_bytes(&bytes).map(|png| (png, None));
        }
    }

    // A few desktop vendors ship a higher-resolution application logo beside
    // the executable while the EXE icon resource remains a legacy raster.
    // Prefer those authoritative assets before invoking Windows extraction.
    #[cfg(target_os = "windows")]
    if let Some(pair) = vendor_asset_icon_pair(&path_str) {
        return Some(pair);
    }

    // Packaged Store apps expose a shell item that is not necessarily the
    // same logo Windows uses in Start and the taskbar. Resolve the package
    // family from the AppsFolder identity (or the executable path inside the
    // package) and prefer its dense 44px logo variants before falling back.
    #[cfg(target_os = "windows")]
    if let Some(pair) = package_logo_pair(&path_str) {
        return Some(pair);
    }

    // .msc consoles carry no icon resource (generic white page); the
    // MMC host executable owns the real admin icon.
    if path_str.to_ascii_lowercase().ends_with(".msc") {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let mmc = PathBuf::from(format!("{windir}\\System32\\mmc.exe"));
        if mmc.is_file() {
            return extract_shell_icon_png(&mmc.to_string_lossy()).map(|png| (png, None));
        }
    }

    // Everything else: extract the shell icon.
    #[cfg(target_os = "windows")]
    {
        if let Some(png) = extract_shell_icon_png(&path_str) {
            return Some((png, None));
        }
    }

    // Fallback: try direct read + decode (for .ico, cached PNGs, etc.)
    if let Ok(bytes) = std::fs::read(path) {
        return decode_image_bytes(&bytes).map(|png| (png, None));
    }
    None
}

fn decode_image_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        image::load_from_memory(bytes)
    }))
    .ok()
    .and_then(|result| result.ok())?;
    normalize_to_square_png(img.into_rgba8())
}

#[cfg(target_os = "windows")]
fn vendor_asset_icon_pair(path: &str) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let target = if path.to_ascii_lowercase().ends_with(".lnk") {
        resolve_lnk_target(path).unwrap_or_else(|| path.to_string())
    } else {
        path.to_string()
    };
    let lower = target.to_ascii_lowercase();
    let executable = PathBuf::from(&target);
    let root = executable.parent()?;

    let decode_file = |relative: &str| -> Option<Vec<u8>> {
        let candidate = root.join(relative);
        let bytes = std::fs::read(&candidate).ok()?;
        decode_image_bytes(&bytes)
    };

    // Desktop ChatGPT builds ship explicit dark/light app icons beside the
    // executable. Dark surface = white glyph, light surface = black glyph.
    if lower.ends_with(r"\chatgpt.exe") {
        let dark_rel = r"resources\chatgpt-app-dark.ico";
        let light_rel = r"resources\chatgpt-app-light.ico";
        if let Some(dark) = decode_file(dark_rel) {
            let light = decode_file(light_rel);
            let light = light.filter(|light| light != &dark);
            crate::logging::info(&format!(
                "[nex] vendor icon: executable={} assets={} light={}",
                executable.display(),
                root.join(dark_rel).display(),
                light.is_some()
            ));
            return Some((dark, light));
        }
    }

    let candidates: &[&str] = if lower.ends_with(r"\cloudflare warp.exe") {
        &[
            r"data\flutter_assets\assets\app_icon\pngs\cloudflare-one-client-logo.png",
        ]
    } else if lower.ends_with(r"\steam.exe") {
        &[r"public\steam_tray.ico", r"public\steam_offline.ico"]
    } else if lower.ends_with(r"\photoshop.exe") {
        &[
            r"AMT\Core key files\AddRemoveInfo\ps_cc_folder_plugin.ico",
            r"AMT\Core key files\AddRemoveInfo\ps_cc_folder.ico",
        ]
    } else {
        &[]
    };
    for relative in candidates {
        let candidate = root.join(relative);
        let Ok(bytes) = std::fs::read(&candidate) else { continue };
        if let Some(png) = decode_image_bytes(&bytes) {
            crate::logging::info(&format!(
                "[nex] vendor icon: executable={} asset={}",
                executable.display(),
                candidate.display()
            ));
            return Some((png, None));
        }
    }
    None
}

fn package_family(apps_folder_path: &str) -> Option<String> {
    let identity = apps_folder_path
        .strip_prefix("shell:AppsFolder\\")
        .or_else(|| apps_folder_path.strip_prefix("shell:AppsFolder/"))?;
    let family = identity.split('!').next()?.trim();
    let Some((package_name, publisher_id)) = family.rsplit_once('_') else {
        return None;
    };
    if package_name.is_empty()
        || publisher_id.is_empty()
        || package_name.contains('\\')
        || package_name.contains('/')
    {
        return None;
    }
    Some(family.to_string())
}

fn cached_package_dirs(family: &str) -> Option<Vec<PathBuf>> {
    let mut cache = PACKAGE_DIR_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()?;
    let entry = cache.get(family)?;
    if entry.resolved_at.elapsed() >= PACKAGE_MISS_TTL {
        cache.remove(family);
        return None;
    }
    // A remembered miss: the family has no install folder for this user. This is
    // a real answer, not an absent one - returning it is what stops the caller
    // from resolving the same nothing again.
    if entry.dirs.is_empty() {
        return Some(Vec::new());
    }
    let live = entry
        .dirs
        .iter()
        .filter(|path| path.is_dir())
        .cloned()
        .collect::<Vec<_>>();
    if live.is_empty() {
        // The install moved or was removed (a Store update reinstalls into a new
        // versioned folder): forget it so the next call resolves again.
        cache.remove(family);
        return None;
    }
    if let Some(slot) = cache.get_mut(family) {
        slot.dirs = live.clone();
    }
    Some(live)
}

fn remember_package_dirs(family: &str, dirs: &[PathBuf]) {
    // An empty list is remembered on purpose: it is the answer "this family has
    // no install folder for this user", and not remembering it is what made the
    // same miss cost a filesystem scan (and, before CIQ-259, a PowerShell start)
    // on every call for that icon.
    if let Ok(mut cache) = PACKAGE_DIR_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cache.insert(
            family.to_string(),
            PackageDirs {
                dirs: dirs.to_vec(),
                resolved_at: Instant::now(),
            },
        );
    }
}

#[cfg(target_os = "windows")]
fn native_package_full_names(family: &str) -> Vec<String> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;

    let family_wide: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
    let mut count = 0u32;
    let mut buffer_len = 0u32;
    let status = unsafe {
        GetPackagesByPackageFamily(
            family_wide.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut buffer_len,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER || count == 0 || buffer_len == 0 {
        return Vec::new();
    }

    let mut buffer = vec![0u16; buffer_len as usize];
    let mut pointers = vec![std::ptr::null_mut(); count as usize];
    let status = unsafe {
        GetPackagesByPackageFamily(
            family_wide.as_ptr(),
            &mut count,
            pointers.as_mut_ptr(),
            &mut buffer_len,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS {
        return Vec::new();
    }

    pointers
        .into_iter()
        .filter_map(|pointer| {
            if pointer.is_null() {
                return None;
            }
            let mut len = 0usize;
            while unsafe { *pointer.add(len) } != 0 {
                len += 1;
            }
            let name = unsafe { std::slice::from_raw_parts(pointer, len) };
            String::from_utf16(name).ok().filter(|name| !name.is_empty())
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn native_package_install_path(package_full_name: &str) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackagePathByFullName;

    let full_name_wide: Vec<u16> = package_full_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut path_len = 0u32;
    let status = unsafe {
        GetPackagePathByFullName(
            full_name_wide.as_ptr(),
            &mut path_len,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER || path_len == 0 {
        return None;
    }

    let mut buffer = vec![0u16; path_len as usize];
    let status = unsafe {
        GetPackagePathByFullName(
            full_name_wide.as_ptr(),
            &mut path_len,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = buffer.iter().position(|value| *value == 0).unwrap_or(buffer.len());
    String::from_utf16(&buffer[..len]).ok().map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn resolve_package_dirs(family: &str) -> Vec<PathBuf> {
    if let Some(dirs) = cached_package_dirs(family) {
        return dirs;
    }

    let Some((package_name, publisher_id)) = family.rsplit_once('_') else {
        return Vec::new();
    };
    let program_files = std::env::var_os("ProgramFiles");
    let mut packages = program_files
        .map(|root| PathBuf::from(root).join("WindowsApps"))
        .and_then(|package_root| std::fs::read_dir(package_root).ok())
        .into_iter()
        .flat_map(|entries| entries.filter_map(Result::ok))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with(&format!("{package_name}_"))
                        && name.ends_with(&format!("__{publisher_id}"))
                })
        })
        .collect::<Vec<_>>();

    #[cfg(target_os = "windows")]
    if packages.is_empty() {
        for full_name in native_package_full_names(family) {
            if let Some(path) = native_package_install_path(&full_name) {
                packages.push(path);
            }
        }
    }
    // No interpreter fallback here on purpose (CIQ-259).
    //
    // This used to end with a hidden `powershell.exe -Command "(Get-AppxPackage |
    // Where-Object { $_.PackageFamilyName -eq '…' }).InstallLocation"`, spawned on
    // the icon-prefetch thread with no timeout, whenever the two lookups above came
    // back empty - which is exactly the case where `Get-AppxPackage` (current user by
    // default) also finds nothing. So it could not succeed where the native calls
    // failed, it could only block the thread that serves every row icon, and it gave
    // an antivirus heuristic a hidden interpreter start triggered by typing.
    //
    // `GetPackagesByPackageFamily` is the same deployment query the shell uses and
    // needs no directory access, so it covers what the interpreter could.
    if packages.is_empty() {
        remember_package_dirs(family, &[]);
        return Vec::new();
    }
    // Multiple versions can remain installed. The highest version sorts last
    // for the WindowsApps naming convention; try newest first.
    packages.sort_by(|a, b| b.cmp(a));
    remember_package_dirs(family, &packages);
    packages
}

#[cfg(target_os = "windows")]
fn package_dirs_for_icon_path(path: &str) -> Vec<PathBuf> {
    if let Some(family) = package_family(path) {
        return resolve_package_dirs(&family);
    }
    let lower = path.to_ascii_lowercase();
    let marker = "\\windowsapps\\";
    if let Some(pos) = lower.find(marker) {
        let after = &path[pos + marker.len()..];
        if let Some(end) = after.find(|c| c == (92 as char) || c == '/') {
            let name = &after[..end];
            let root = PathBuf::from(&path[..pos + marker.len()]).join(name);
            if root.join("Assets").is_dir() || root.join("Images").is_dir()
                || root.join("assets").is_dir() || root.join("images").is_dir()
            {
                return vec![root];
            }
            // App execution aliases live under a family-named folder that
            // points at the real versioned package; resolve that family.
            if name.contains('_') {
                let dirs = resolve_package_dirs(name);
                if !dirs.is_empty() {
                    return dirs;
                }
            }
            if root.is_dir() {
                return vec![root];
            }
        }
    }
    if let Some(parent) = std::path::Path::new(path).parent()
        && let Some(name) = parent.file_name().and_then(|v| v.to_str())
        && name.contains('_')
        && !name.contains(' ')
        && parent.join("Assets").is_dir()
    {
        return vec![parent.to_path_buf()];
    }
    Vec::new()
}

#[cfg(target_os = "windows")]
/// Load the same family logo Windows uses for a packaged Start-menu app.
/// AppsFolder's shell provider may return a sparse legacy logo or only a
/// 16/32px bitmap, so the package assets are a more reliable quality source.
/// Returns the dark-surface default and an optional distinct light-surface
/// glyph (`altform-lightunplated`) when the package ships one.
fn package_logo_pair(path: &str) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let packages = package_dirs_for_icon_path(path);
    let family = package_family(path)
        .or_else(|| {
            packages.first().and_then(|p| {
                p.file_name().and_then(|n| n.to_str()).map(str::to_string)
            })
        })
        .unwrap_or_default();
    let mut candidates: Vec<(i32, i32, PathBuf)> = Vec::new();
    for package in packages {
        let roots = ["Assets", "Images"];
        for dir in roots {
            let root = package.join(dir);
            if !root.is_dir() {
                continue;
            }
            for entry in walkdir::WalkDir::new(&root)
                .max_depth(2)
                .into_iter()
                .filter_map(Result::ok)
            {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                if !matches!(path.extension().and_then(|v| v.to_str()), Some(ext) if ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("ico")) {
                    continue;
                }
                if lower.contains("splash")
                    || lower.contains("tile")
                    || lower.contains("lockscreen")
                    || lower.contains("badge")
                    || lower.contains("wide")
                {
                    continue;
                }
                let mut base = 0i32;
                if lower.contains("targetsize-256") { base += 1000; }
                if lower.contains("targetsize-") { base += 400; }
                if lower.contains("applist") { base += 350; }
                if lower.contains("square44") { base += 300; }
                if lower.contains("storelogo") { base += 250; }
                if lower.contains("logo") { base += 150; }
                if lower.contains("scale-400") { base += 100; }
                if base == 0 { continue; }
                if lower.contains("contrast") { base -= 1000; }
                let is_light = lower.contains("lightunplated");
                let is_unplated = !is_light && lower.contains("unplated");
                let dark = base + if is_unplated { 500 } else if is_light { -500 } else { 0 };
                let light = base + if is_light { 500 } else if is_unplated { -500 } else { 0 };
                candidates.push((dark, light, path.to_path_buf()));
            }
        }
    }
    let pick = |which: usize| -> Option<PathBuf> {
        candidates
            .iter()
            .max_by(|a, b| {
                let (sa, sb) = (if which == 0 { a.0 } else { a.1 }, if which == 0 { b.0 } else { b.1 });
                sa.cmp(&sb).then_with(|| b.2.cmp(&a.2))
            })
            .map(|(_, _, path)| path.clone())
    };
    let dark_path = pick(0)?;
    let dark_bytes = std::fs::read(&dark_path).ok()?;
    let dark = decode_image_bytes(&dark_bytes)?;
    let light_path = pick(1).filter(|path| *path != dark_path);
    let light = light_path
        .as_ref()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| decode_image_bytes(&bytes))
        .filter(|light| light != &dark);
    crate::logging::info(&format!(
        "[nex] package icon: family={family} dark={} light={}",
        dark_path.display(),
        light_path
            .as_ref()
            .filter(|_| light.is_some())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "same".into())
    ));
    Some((dark, light))
}

#[cfg(test)]
fn package_logo_png(path: &str) -> Option<Vec<u8>> {
    package_logo_pair(path).map(|(dark, _)| dark)
}

/// Fraction of pixels with meaningful alpha. Shared by the sparse-bitmap
/// guard and the square normalizer.
fn alpha_fill_ratio(img: &image::RgbaImage) -> f32 {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return 0.0;
    }
    let content = img.pixels().filter(|p| p[3] > 8).count();
    content as f32 / (w as f32 * h as f32)
}

/// True when a large bitmap carries only a small glyph: it would serve
/// tiny in the UI and never recover downstream. Small dense natives
/// (32px file icons) are exempt — they render crisp at CSS size.
fn is_sparse_bitmap(img: &image::RgbaImage) -> bool {
    let (w, h) = img.dimensions();
    w.max(h) >= 64 && alpha_fill_ratio(img) < 0.45
}

/// Normalize an arbitrary RGBA image to a square canvas without stretching
/// its artwork. Low-resolution sources stay native-sized; high-resolution
/// padded sources are cropped before fitting to the target canvas.
fn normalize_to_square_png(img: image::RgbaImage) -> Option<Vec<u8>> {
    let target = TARGET_ICON_SIZE;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }

    let mut content_px = 0u64;
    let mut opaque = true;
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..h {
        for x in 0..w {
            let alpha = img.get_pixel(x, y)[3];
            opaque &= alpha == 255;
            if alpha > 8 {
                content_px += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if content_px == 0 {
        return rgba_to_png(img);
    }

    let fill_ratio = content_px as f32 / (w as f32 * h as f32);
    // 45% catches genuinely padded package logos while leaving ordinary
    // full-bleed app icons (for example Notepad) on the existing path.
    let padded = fill_ratio < 0.45;
    let source = if w < 128 || h < 128 || padded {
        let pad = if w < 128 || h < 128 { 1 } else { 2 };
        let x = min_x.saturating_sub(pad);
        let y = min_y.saturating_sub(pad);
        let x2 = max_x.saturating_add(pad).min(w - 1);
        let y2 = max_y.saturating_add(pad).min(h - 1);
        image::imageops::crop_imm(&img, x, y, x2 - x + 1, y2 - y + 1).to_image()
    } else {
        img
    };

    // True 16/32px icon resources are too small for the fixed CSS slot.
    // Upscale only these tiny sources into the normalized canvas; larger
    // native sources keep their pixels and avoid introducing blur.
    let tiny_native = w <= 32 && h <= 32;
    if w < 128 || h < 128 {
        if !tiny_native {
            return rgba_to_png(source);
        }
    }

    use image::imageops::{self, FilterType};
    let scale = (target as f32 / source.width() as f32)
        .min(target as f32 / source.height() as f32)
        .min(if tiny_native { f32::MAX } else { 1.0 });

    let dst_w = ((source.width() as f32 * scale).round() as u32).max(1);
    let dst_h = ((source.height() as f32 * scale).round() as u32).max(1);
    let resized = if source.dimensions() == (dst_w, dst_h) {
        source
    } else if opaque {
        // No transparency to correct: preserve the fast original u8 path.
        imageops::resize(&source, dst_w, dst_h, FilterType::Lanczos3)
    } else {
        super::icon_raster::resize_with_coverage(&source, dst_w, dst_h, FilterType::Lanczos3)
    };
    let mut canvas = image::RgbaImage::from_pixel(
        target,
        target,
        image::Rgba([0, 0, 0, 0]),
    );
    let x = (target - dst_w) / 2;
    let y = (target - dst_h) / 2;
    imageops::overlay(&mut canvas, &resized, x as i64, y as i64);
    rgba_to_png(canvas)
}


fn rgba_to_png(rgba: image::RgbaImage) -> Option<Vec<u8>> {
    let (width, height) = rgba.dimensions();
    let mut out = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut out,
        rgba.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .ok()?;
    Some(out.into_inner())
}

// Convert the GDI compositing representation to the straight RGBA expected
// by PNG and the shared normalizer. Never apply this to decoded PNG pixels.
#[cfg(any(target_os = "windows", test))]
fn unassociate_gdi_rgba(rgba: &mut [u8]) {
    for pixel in rgba.chunks_exact_mut(4) {
        let a = u32::from(pixel[3]);
        match a {
            255 => {}
            0 => pixel[..3].fill(0),
            _ => {
                for channel in &mut pixel[..3] {
                    *channel = ((u32::from(*channel) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn straighten_shell_bitmap(rgba: &mut [u8]) {
    // ICONONLY normally supplies compositable colors. A visible channel
    // above its own alpha proves a provider already supplied straight data.
    // RGB under zero coverage is unrelated payload, not a format signal.
    if !rgba.chunks_exact(4).any(|p| p[3] != 0 && p[..3].iter().any(|c| *c > p[3])) {
        unassociate_gdi_rgba(rgba);
    }
}

#[cfg(any(target_os = "windows", test))]
fn recover_gdi_alpha(rgba: &mut [u8]) {
    let alpha_present = rgba.chunks_exact(4).any(|pixel| pixel[3] != 0);
    if alpha_present {
        // DrawIconEx(DI_NORMAL) uses AC_SRC_OVER on a clear DIB for 32-bit
        // alpha icons. Its output color already contains the coverage once.
        unassociate_gdi_rgba(rgba);
        return;
    }
    let rgb_present = rgba.chunks_exact(4).any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0);
    if !rgb_present {
        return;
    }
    // Some legacy icon resources render through GDI with RGB populated but
    // alpha left at zero. Treat the strongest color channel as coverage;
    // this restores those icons without changing resources with real alpha.
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[3] = pixel[0].max(pixel[1]).max(pixel[2]);
    }
}

#[cfg(target_os = "windows")]
fn icon_to_rgba_png(hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON, size: i32) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, CreateDIBSection, SelectObject, DeleteObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::DrawIconEx;

    unsafe {
        let hdc = CreateCompatibleDC(std::ptr::null_mut());
        if hdc.is_null() { return None; }

        // Create a 32-bit BGRA DIB section to render the icon into.
        let mut header: BITMAPINFOHEADER = std::mem::zeroed();
        header.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        header.biWidth = size;
        header.biHeight = -size; // top-down
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB;

        let mut bmpinfo: BITMAPINFO = std::mem::zeroed();
        bmpinfo.bmiHeader = header;

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            hdc,
            &bmpinfo,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            DeleteDC(hdc);
            return None;
        }

        let old_bmp = SelectObject(hdc, hbmp as _);
        // Fill with transparent black.
        let pixel_count = (size * size) as usize;
        std::ptr::write_bytes(bits, 0, pixel_count * 4);

        DrawIconEx(hdc, 0, 0, hicon, size, size, 0, std::ptr::null_mut(), 0x0003);

        SelectObject(hdc, old_bmp);

        // Read back the BGRA pixels, swap to RGBA.
        let pixels = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
        let mut rgba = vec![0u8; pixel_count * 4];
        for (i, chunk) in pixels.chunks_exact(4).enumerate() {
            rgba[i * 4] = chunk[2];     // R ← B
            rgba[i * 4 + 1] = chunk[1]; // G ← G
            rgba[i * 4 + 2] = chunk[0]; // B ← R
            rgba[i * 4 + 3] = chunk[3]; // A ← A
        }
        recover_gdi_alpha(&mut rgba);

        DeleteObject(hbmp as _);
        DeleteDC(hdc);

        let img = image::RgbaImage::from_raw(size as u32, size as u32, rgba)?;
        normalize_to_square_png(img)
    }
}

#[cfg(not(target_os = "windows"))]
fn icon_to_rgba_png(_hicon: *mut std::ffi::c_void, _size: i32) -> Option<Vec<u8>> {
    None
}

/// Install the official Settings icons font privately (once per
/// process, never system-visible). Best-effort: failure just falls
/// back to the Segoe families in the render path.
#[cfg(target_os = "windows")]
fn ensure_settings_icons_installed() {
    use std::sync::OnceLock;
    use windows_sys::Win32::Graphics::Gdi::{AddFontResourceExW, FR_PRIVATE};
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    let _ = INSTALLED.get_or_init(|| {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let path = format!(
            "{windir}\\SystemResources\\Windows.UI.SettingsAppThreshold\\SystemSettings\\Assets\\Fonts\\SettingsIcons.ttf"
        );
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let added = unsafe { AddFontResourceExW(wide.as_ptr(), FR_PRIVATE, std::ptr::null_mut()) };
        added != 0
    });
}

/// Render a Settings page glyph (`ms-settings:{uri}`) as a white
/// Segoe Fluent Icons / Segoe MDL2 Assets glyph on a transparent
/// 128px canvas, normalized to PNG. The overlay tints it per theme
/// via CSS (`img.icon.glyph`).
#[cfg(target_os = "windows")]
fn settings_glyph_png(uri: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, CreateDIBSection, SelectObject, DeleteObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        CreateFontW, DrawTextW, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER,
        SetBkMode, TRANSPARENT, GetTextFaceW, SetTextColor,
    };

    const SIZE: i32 = TARGET_ICON_SIZE as i32;
    let glyph: u16 = crate::settings_catalog::settings_glyph(uri);
    let file_font = crate::settings_catalog::settings_glyph_is_file_font(uri);
    let text = [glyph, 0u16];
    let fail = |msg: &str| {
        crate::logging::warn(&format!("[nex] settings glyph '{uri}' U+{glyph:04X}: {msg}"));
        None
    };

    unsafe {
        let hdc = CreateCompatibleDC(std::ptr::null_mut());
        if hdc.is_null() { return fail("CreateCompatibleDC failed"); }

        let mut header: BITMAPINFOHEADER = std::mem::zeroed();
        header.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        header.biWidth = SIZE;
        header.biHeight = -SIZE; // top-down
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB;

        let mut bmpinfo: BITMAPINFO = std::mem::zeroed();
        bmpinfo.bmiHeader = header;

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            hdc,
            &bmpinfo,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            DeleteDC(hdc);
            return fail("CreateDIBSection failed");
        }
        let old_bmp = SelectObject(hdc, hbmp as _);
        let pixel_count = (SIZE * SIZE) as usize;
        std::ptr::write_bytes(bits, 0, pixel_count * 4);

        // Official SettingsIcons.ttf for file-font pages (privately
        // installed, never system-visible); Segoe families otherwise.
        // Order: official file, Segoe Fluent, Segoe MDL2.
        let mut families: Vec<Vec<u16>> = Vec::new();
        if file_font {
            ensure_settings_icons_installed();
            families.push(
                "Settings Fluent Icons".encode_utf16().chain(std::iter::once(0)).collect(),
            );
        }
        families.push(
            "Segoe Fluent Icons".encode_utf16().chain(std::iter::once(0)).collect(),
        );
        families.push(
            "Segoe MDL2 Assets".encode_utf16().chain(std::iter::once(0)).collect(),
        );
        let mut hfont = std::ptr::null_mut();
        for family in &families {
            let candidate = CreateFontW(
                -(SIZE * 3 / 4), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 4, 0, family.as_ptr(),
            );
            if candidate.is_null() {
                continue;
            }
            // Confirm the face actually resolved (missing font → GDI
            // substitutes and the glyph renders as a tofu box).
            let mut face = [0u16; 64];
            let old_font = SelectObject(hdc, candidate as _);
            let face_len = GetTextFaceW(hdc, face.len() as i32, face.as_mut_ptr());
            let want: Vec<u16> = family.iter().copied().take_while(|&c| c != 0).collect();
            let mut got: &[u16] = &face[..face_len.max(0) as usize];
            if got.last() == Some(&0) {
                got = &got[..got.len() - 1];
            }
            let matches = got.len() == want.len()
                && got.iter().zip(want.iter()).all(|(a, b)| {
                    char::from_u32(*a as u32)
                        .map(|c| c.to_ascii_lowercase())
                        == char::from_u32(*b as u32).map(|c| c.to_ascii_lowercase())
                });
            SelectObject(hdc, old_font);
            if matches {
                hfont = candidate;
                break;
            }
            DeleteObject(candidate as _);
        }
        if hfont.is_null() {
            SelectObject(hdc, old_bmp);
            DeleteObject(hbmp as _);
            DeleteDC(hdc);
            return fail("no icon font available (SettingsIcons / Segoe Fluent / Segoe MDL2)");
        }

        let old_font = SelectObject(hdc, hfont as _);
        SetBkMode(hdc, TRANSPARENT as i32);
        let rect = windows_sys::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: SIZE,
            bottom: SIZE,
        };
        // White glyph; the web layer tints per theme.
        SetTextColor(hdc, 0x00FF_FFFF);
        let _ = DrawTextW(
            hdc,
            text.as_ptr(),
            -1,
            &rect as *const _ as *mut _,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );

        // GDI text into a 32bpp DIB writes RGB only — the alpha channel
        // stays 0, which would produce a fully transparent PNG. Derive
        // alpha from the max channel (covers grayscale AA + ClearType
        // fringes acceptably); background pixels stay 0.
        {
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, pixel_count * 4);
            for chunk in pixels.chunks_exact_mut(4) {
                let r = chunk[2] as u32;
                let g = chunk[1] as u32;
                let b = chunk[0] as u32;
                chunk[3] = r.max(g).max(b) as u8;
            }
        }

        SelectObject(hdc, old_font);
        SelectObject(hdc, old_bmp);

        // BGRA → RGBA.
        let pixels = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
        let mut rgba = vec![0u8; pixel_count * 4];
        for (i, chunk) in pixels.chunks_exact(4).enumerate() {
            rgba[i * 4] = chunk[2];
            rgba[i * 4 + 1] = chunk[1];
            rgba[i * 4 + 2] = chunk[0];
            rgba[i * 4 + 3] = chunk[3];
        }

        DeleteObject(hfont as _);
        DeleteObject(hbmp as _);
        DeleteDC(hdc);

        let img = image::RgbaImage::from_raw(SIZE as u32, SIZE as u32, rgba)?;
        // Encode the canvas as-is. `normalize_to_square_png` alpha-crops a
        // sparse image, which turned a centered glyph into a 64x63 sliver and
        // made the glyph scale jump around between catalog pages.
        rgba_to_png(img)
    }
}

#[cfg(not(target_os = "windows"))]
fn settings_glyph_png(_uri: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(target_os = "windows")]
/// COM vtable for IShellItemImageFactory.
/// GUID: {BCC18B79-BA16-442F-80C4-8A59C30C463B}
#[repr(C)]
struct IShellItemImageFactoryVtbl {
    // IUnknown
    query_interface: unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        riid: *const windows_sys::core::GUID,
        ppv: *mut *mut std::ffi::c_void,
    ) -> windows_sys::core::HRESULT,
    add_ref: unsafe extern "system" fn(this: *mut std::ffi::c_void) -> u32,
    release: unsafe extern "system" fn(this: *mut std::ffi::c_void) -> u32,
    // IShellItemImageFactory
    get_image: unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        size: windows_sys::Win32::Foundation::SIZE,
        flags: u32,
        phbitmap: *mut windows_sys::Win32::Graphics::Gdi::HBITMAP,
    ) -> windows_sys::core::HRESULT,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct IShellItemImageFactory {
    lp_vtbl: *const IShellItemImageFactoryVtbl,
}

#[cfg(target_os = "windows")]
const IID_ISHELL_ITEM_IMAGE_FACTORY: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xBCC18B79_BA16_442F_80C4_8A59C30C463B);

#[cfg(target_os = "windows")]
const SIIGBF_ICONONLY: u32 = 0x00000100;
#[cfg(target_os = "windows")]
const SIIGBF_BIGGERSIZEOK: u32 = 0x00000001;

#[cfg(target_os = "windows")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(
        pszPath: *const u16,
        pbc: *const std::ffi::c_void,
        riid: *const windows_sys::core::GUID,
        ppv: *mut *mut std::ffi::c_void,
    ) -> windows_sys::core::HRESULT;
}

/// Request 256 for every item; files whose shell icon lacks hi-res just
/// return their native smaller bitmap (no upscale) thanks to BIGGERSIZEOK
/// without RESIZETOFIT.
fn extraction_size_for_path(path: &str) -> i32 {
    let _ = path;
    EXTRACT_ICON_SIZE
}

/// Primary icon extraction: IShellItemImageFactory::GetImage.
/// Returns HBITMAP that we render into an RGBA buffer via GDI.
/// Works for all shell types: .exe, .lnk, .ico, shell:AppsFolder\...
#[cfg(target_os = "windows")]
pub(crate) fn shell_item_image_factory_png(shell_path: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        DeleteObject, HBITMAP,
    };

    let wide: Vec<u16> = shell_path.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut item: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = SHCreateItemFromParsingName(
            wide.as_ptr(),
            std::ptr::null(),
            &IID_ISHELL_ITEM_IMAGE_FACTORY,
            &mut item,
        );
        if hr < 0 || item.is_null() {
            return None;
        }
        let factory = &*(item as *const IShellItemImageFactory);

        let size_px = extraction_size_for_path(shell_path);
        let size = windows_sys::Win32::Foundation::SIZE {
            cx: size_px,
            cy: size_px,
        };

        let mut hbmp: HBITMAP = std::ptr::null_mut();
        // SIIGBF_ICONONLY: never let the shell substitute a content
        // thumbnail (image/video/PDF files). SIIGBF_BIGGERSIZEOK without
        // RESIZETOFIT returns the native bitmap (no forced upscale):
        // items with real 256px icons yield hi-res, small 16/32px natives
        // pass through untouched at native size (crisp at 24px CSS).
        let hr = ((*factory.lp_vtbl).get_image)(
            item,
            size,
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            &mut hbmp,
        );
        ((*factory.lp_vtbl).release)(item);

        if hr < 0 || hbmp.is_null() {
            return None;
        }

        let png = hbitmap_to_rgba_png(hbmp, size_px);
        DeleteObject(hbmp as _);
        png
    }
}

#[cfg(target_os = "windows")]
/// Render an HBITMAP into an RGBA buffer via GetDIBits, then normalize to PNG.
/// Hi-res sources (>= 128px) fill the target canvas; small native bitmaps
/// render at native size to avoid blur from upscaling 16/32→256.
fn hbitmap_to_rgba_png(hbmp: windows_sys::Win32::Graphics::Gdi::HBITMAP, target_size: i32) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, SelectObject, ReleaseDC, DeleteObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, GetDC,
        GetObjectW, BITMAP, StretchBlt, SRCCOPY, CreateDIBSection,
    };

    unsafe {
        // Query actual bitmap dimensions.
        let mut bm: BITMAP = std::mem::zeroed();
        if GetObjectW(hbmp as _, std::mem::size_of::<BITMAP>() as i32, (&mut bm) as *mut _ as _) == 0 {
            return None;
        }
        let src_w = bm.bmWidth;
        let src_h = bm.bmHeight;
        if src_w <= 0 || src_h <= 0 {
            return None;
        }

        // Small native icons (16/32px — most generic file types) must NOT
        // be stretched to the 256px canvas: that produces blur. Only
        // hi-res sources (>= 128px) fill the target canvas; small sources
        // render at native size — normalize_to_square_png passes them
        // through untouched and CSS object-fit handles display.
        let src_min = src_w.min(src_h);
        let canvas = if src_min >= 128 { target_size } else { src_w };

        let screen_dc = GetDC(std::ptr::null_mut());
        let src_dc = CreateCompatibleDC(screen_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        if src_dc.is_null() {
            return None;
        }

        let old_src = SelectObject(src_dc, hbmp as _);

        // Create a 32-bit BGRA DIB sized to the canvas (source or target).
        let mut header: BITMAPINFOHEADER = std::mem::zeroed();
        header.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        header.biWidth = canvas;
        header.biHeight = -canvas; // top-down
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB;

        let mut bmpinfo: BITMAPINFO = std::mem::zeroed();
        bmpinfo.bmiHeader = header;

        let dst_dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dst_bmp = CreateDIBSection(
            dst_dc, &bmpinfo, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0,
        );
        if dst_bmp.is_null() || bits.is_null() {
            SelectObject(src_dc, old_src);
            DeleteDC(src_dc);
            DeleteDC(dst_dc);
            return None;
        }
        let old_dst = SelectObject(dst_dc, dst_bmp as _);

        // Fill with transparent black, then blit the source into the canvas.
        let pixel_count = (canvas * canvas) as usize;
        std::ptr::write_bytes(bits, 0, pixel_count * 4);
        StretchBlt(dst_dc, 0, 0, canvas, canvas, src_dc, 0, 0, src_w, src_h, SRCCOPY);

        SelectObject(src_dc, old_src);
        DeleteDC(src_dc);
        SelectObject(dst_dc, old_dst);

        // Read back the BGRA pixels, swap to RGBA.
        let pixels = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
        let mut rgba = vec![0u8; pixel_count * 4];
        for (i, chunk) in pixels.chunks_exact(4).enumerate() {
            rgba[i * 4] = chunk[2];     // R ← B
            rgba[i * 4 + 1] = chunk[1]; // G ← G
            rgba[i * 4 + 2] = chunk[0]; // B ← R
            rgba[i * 4 + 3] = chunk[3]; // A ← A
        }

        DeleteObject(dst_bmp as _);
        DeleteDC(dst_dc);

        // SRCCOPY preserves the original icon-only shell bitmap's channels.
        straighten_shell_bitmap(&mut rgba);
        let img = image::RgbaImage::from_raw(canvas as u32, canvas as u32, rgba)?;
        // Sparse large bitmaps (a 24px frame on 128px transparency from
        // shell items without hi-res art) serve tiny and never recover
        // downstream: reject so the chain falls to denser extractors.
        if is_sparse_bitmap(&img) {
            crate::logging::info(&format!(
                "[nex] icon: sparse {canvas}px bitmap rejected (fill={:.1}%)",
                alpha_fill_ratio(&img) * 100.0,
            ));
            return None;
        }
        normalize_to_square_png(img)
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn shell_item_image_factory_png(_shell_path: &str) -> Option<Vec<u8>> {
    None
}

/// Extract the best quality icon from a file. Shell extraction is universal,
/// but it can legally return only a 16/32px bitmap even when the executable
/// embeds a larger resource. Try the executable resource first, then accept
/// the shell result only when it is the best available fallback.
#[cfg(target_os = "windows")]
fn extract_shell_icon_png(shell_path: &str) -> Option<Vec<u8>> {
    let resolved_target = if shell_path.to_ascii_lowercase().ends_with(".lnk") {
        resolve_lnk_target(shell_path)
    } else {
        None
    };
    let resource_paths = resolved_target
        .as_deref()
        .into_iter()
        .chain(std::iter::once(shell_path));

    // PrivateExtractIconsW reads the actual multi-size icon resource from
    // EXE/ICO/DLL files. This is the path Windows uses for many desktop apps.
    for path in resource_paths.clone() {
        if !path.starts_with("shell:") {
            if let Some(png) = private_extract_icons_png(path) {
                return Some(png);
            }
        }
    }

    // IShellItemImageFactory handles virtual shell items and packaged apps.
    // It remains the preferred fallback for paths without a filesystem icon.
    if let Some(png) = shell_item_image_factory_png(shell_path) {
        return Some(png);
    }

    extract_shell_icon_fallback(shell_path)
}

#[cfg(target_os = "windows")]
fn resolve_lnk_target(path: &str) -> Option<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    if bytes.len() < 76 { return None; }

    // Validate Shell Link CLSID: {00021401-0000-0000-C000-000000000046}
    const EXPECTED_CLSID: [u8; 16] = [
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ];
    if bytes[4..20] != EXPECTED_CLSID { return None; }

    // Parse LinkFlags at offset 0x14 (DWORD, little-endian).
    let link_flags = u32::from_le_bytes(bytes[0x14..0x18].try_into().ok()?);
    let has_link_info = (link_flags & 0x02) != 0;
    if !has_link_info { return None; }

    let mut pos: usize = 76; // after fixed ShellLinkHeader

    // Skip LinkTargetIDList if present (flag 0x01).
    if (link_flags & 0x01) != 0 {
        loop {
            if pos + 2 > bytes.len() { return None; }
            let cb = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?);
            if cb == 0 { break; } // terminal ID
            pos += cb as usize;
        }
        pos += 2; // skip the terminal ID WORD
    }

    // Now at LinkInfo structure.
    if pos + 20 > bytes.len() { return None; }
    let link_info_size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?);
    if pos + link_info_size as usize > bytes.len() { return None; }

    let local_base_path_offset = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().ok()?);
    if local_base_path_offset == 0 { return None; }

    let base_start = pos + local_base_path_offset as usize;
    if base_start + 2 > bytes.len() { return None; }

    // Read null-terminated UTF-16 string at base_start.
    let mut end = base_start;
    while end + 2 <= bytes.len() {
        if bytes[end] == 0 && bytes[end + 1] == 0 { break; }
        end += 2;
    }

    let wide = bytes[base_start..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect::<Vec<_>>();
    let target = String::from_utf16(&wide).ok()?;
    if target.is_empty() { None } else { Some(target) }
}

#[cfg(target_os = "windows")]
pub(super) fn private_extract_icons_png(path: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hicon: HICON = std::ptr::null_mut();

    let count = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW(
            wide.as_ptr(),
            0,
            EXTRACT_ICON_SIZE,
            EXTRACT_ICON_SIZE,
            &mut hicon,
            std::ptr::null_mut(),
            1,
            0,
        )
    };

    if count == 0 || hicon.is_null() {
        return None;
    }

    let png = icon_to_rgba_png(hicon, EXTRACT_ICON_SIZE);
    unsafe { DestroyIcon(hicon); }
    png
}

#[cfg(target_os = "windows")]
pub(crate) fn extract_shell_icon_fallback(shell_path: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHParseDisplayName, SHFILEINFOW,
        SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL,
    };
    use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    use windows_sys::Win32::System::Com::CoTaskMemFree;

    let wide: Vec<u16> = shell_path.encode_utf16().chain(std::iter::once(0)).collect();

    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    let hr = unsafe {
        SHParseDisplayName(wide.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, std::ptr::null_mut())
    };
    if hr < 0 || pidl.is_null() {
        return None;
    }

    let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let ret = unsafe {
        SHGetFileInfoW(
            pidl as *const u16,
            0,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    unsafe { CoTaskMemFree(pidl as _); }

    if ret == 0 || sfi.hIcon.is_null() {
        return None;
    }

    let png = icon_to_rgba_png(sfi.hIcon as windows_sys::Win32::UI::WindowsAndMessaging::HICON, 64);
    unsafe { DestroyIcon(sfi.hIcon); }
    png
}

fn ensure_worker_com_initialized() {
    // Initialize COM once per thread lifetime. The persistent
    // nex-icon-prefetch thread calls this repeatedly; calling
    // CoInitializeEx/CoUninitialize on every batch wastes cycles
    // and risks COM state churn. Using MTA (COINIT_MULTITHREADED)
    // so ExitProcess can terminate this thread without deadlocking
    // on COM apartment teardown.
    #[cfg(target_os = "windows")]
    {
        thread_local! {
            static COM_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        COM_INIT.with(|flag| {
            if !flag.get() {
                unsafe {
                    let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                        std::ptr::null(),
                        0, // COINIT_MULTITHREADED
                    );
                }
                flag.set(true);
            }
        });
    }
    // Note: CoUninitialize is intentionally omitted. COM is cleaned
    // up by ExitProcess when the process terminates. Calling
    // CoUninitialize here would undo the initialization for the
    // entire thread, requiring re-initialization on the next call.
}

/// COM for one batch on a borrowed thread, released on drop. Only a
/// successful `CoInitializeEx` (S_OK or S_FALSE) is paired with
/// `CoUninitialize`; a thread already in another apartment is left alone.
#[cfg(feature = "gpui-panel")]
struct ScopedCom {
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    entered: bool,
}

#[cfg(feature = "gpui-panel")]
impl ScopedCom {
    fn enter() -> Self {
        #[cfg(target_os = "windows")]
        {
            let hr = unsafe {
                windows_sys::Win32::System::Com::CoInitializeEx(
                    std::ptr::null(),
                    0, // COINIT_MULTITHREADED, same as the prefetch worker
                )
            };
            Self { entered: hr >= 0 }
        }
        #[cfg(not(target_os = "windows"))]
        Self { entered: false }
    }
}

#[cfg(feature = "gpui-panel")]
impl Drop for ScopedCom {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if self.entered {
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}

fn unique_cold_icon_paths(paths: &[String], cache: &IconCache) -> Vec<(usize, String)> {
    // Dedup by path: repeated exes (two shortcuts to the same target)
    // decode once. Skip warm entries so a superseding keystroke's
    // inline pass isn't repeated by the tail loop.
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    let mut cold = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        if !path.is_empty()
            && seen.insert(path.clone())
            && !cache.has_fresh(path)
        {
            cold.push((index, path.clone()));
        }
    }
    cold
}

fn decode_icon_paths(cache: &IconCache, paths: &[(usize, String)]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let worker_count = std::thread::available_parallelism()
        .map(|count| count.get().min(4).max(1))
        .unwrap_or(1);
    if worker_count <= 1 || paths.len() <= 1 {
        ensure_worker_com_initialized();
        return paths
            .iter()
            .filter_map(|(index, path)| {
                cache.png_bytes(path).map(|_| (index, path.clone()))
            })
            .map(|(_, path)| path)
            .collect();
    }

    let chunk_size = paths.len().div_ceil(worker_count);
    let mut decoded = Vec::with_capacity(paths.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in paths.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                ensure_worker_com_initialized();
                let mut local = Vec::with_capacity(chunk.len());
                for (index, path) in chunk {
                    if cache.png_bytes(path).is_some() {
                        local.push((*index, path.clone()));
                    }
                }
                local
            }));
        }
        for handle in handles {
            decoded.extend(handle.join().unwrap_or_default());
        }
    });
    decoded.sort_by_key(|(index, _)| *index);
    decoded.into_iter().map(|(_, path)| path).collect()
}

#[cfg(target_os = "windows")]
fn warm_package_locations(paths: &[(usize, String)]) {
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    for (_, path) in paths {
        if let Some(family) = package_family(path) {
            if seen.insert(family.clone()) {
                let _ = resolve_package_dirs(&family);
            }
        }
    }
}

pub(crate) fn prefetch_icon_paths(cache: &IconCache, paths: &[String]) -> Vec<String> {
    ensure_worker_com_initialized();
    let cold = unique_cold_icon_paths(paths, cache);
    #[cfg(target_os = "windows")]
    warm_package_locations(&cold);
    decode_icon_paths(cache, &cold)
}

#[cfg(test)]
mod tests {
    use super::*;


    /// A 32x32 PNG on disk, so the cache decodes it through the plain image
    /// path (no shell, no vendor assets).
    fn temp_png(dir: &std::path::Path) -> String {
        let mut out = Vec::new();
        {
            let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([10, 20, 30, 255]));
            let mut enc = image::codecs::png::PngEncoder::new(&mut out);
            use image::ImageEncoder;
            enc.write_image(img.as_raw(), 32, 32, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        let path = dir.join("icon.png");
        std::fs::write(&path, &out).unwrap();
        path.to_string_lossy().to_string()
    }

    #[test]
    fn data_uri_is_sent_once_until_the_page_is_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = temp_png(dir.path());
        let cache = IconCache::default();
        assert!(cache.png_bytes(&path).is_some(), "icon decodes");
        assert!(cache.data_uri_unsent(&path).is_some(), "first push carries it");
        assert!(
            cache.data_uri_unsent(&path).is_none(),
            "a repeat push must not resend an icon the page already holds"
        );
        assert!(
            cache.data_uri_cached(&path).is_some(),
            "the icon is still cached, it is only not re-sent"
        );
        // A rebuilt WebView starts empty again.
        cache.clear_sent();
        assert!(
            cache.data_uri_unsent(&path).is_some(),
            "a fresh page needs every icon again"
        );
    }

    #[test]
    fn empty_path_returns_none() {
        let cache = IconCache::default();
        assert!(cache.png_bytes("").is_none());
    }

    #[test]
    fn missing_icon_paths_decode_to_empty_list() {
        let cache = IconCache::default();
        let paths = vec![
            (1, String::from(r"C:\nex-icon-test-missing-a.exe")),
            (0, String::from(r"C:\nex-icon-test-missing-b.exe")),
        ];
        assert!(decode_icon_paths(&cache, &paths).is_empty());
    }

    /// A path that produced nothing must not go back through the extractors on
    /// every result push: each attempt is several shell calls, and the row's
    /// visibility re-pushes it on every keystroke.
    #[test]
    fn a_path_without_an_icon_is_decoded_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no-icon-here.exe");
        let path = path.to_string_lossy().to_string();
        let cache = IconCache::default();
        take_decode_attempts();

        assert!(cache.png_bytes(&path).is_none(), "no icon for a missing file");
        assert_eq!(take_decode_attempts(), 1, "first lookup extracts");

        for _ in 0..5 {
            assert!(cache.png_bytes(&path).is_none());
        }
        assert_eq!(
            take_decode_attempts(),
            0,
            "repeat pushes must not re-run the extraction chain"
        );
        assert!(
            cache.has_fresh(&path),
            "a failed path is not cold work for the prefetch thread"
        );
    }

    /// A source that exists but yields no icon is remembered against its
    /// fingerprint, so it is retried exactly when the file changes - and not
    /// before, because an unchanged file cannot start producing one.
    ///
    /// A path that does *not* exist has no fingerprint to watch, which is what
    /// `an_unfingerprinted_failure_expires` covers.
    #[test]
    fn a_fingerprinted_failure_is_retried_only_when_the_source_changes() {
        // An existing file that decodes to nothing: a zero-byte `.png`, which
        // takes the direct image path and fails there. A real `.exe` cannot be
        // used for this, because the shell returns a generic icon for anything
        // it can stat - which is why the deleted/unreadable case below is the
        // one that actually needs the retry window.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken-icon.png");
        let path = path.to_string_lossy().to_string();
        std::fs::write(&path, b"").unwrap();
        let cache = IconCache::default();
        take_decode_attempts();

        assert!(cache.png_bytes(&path).is_none(), "empty png cannot decode");
        assert_eq!(take_decode_attempts(), 1);

        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(
            take_decode_attempts(),
            0,
            "the same unchanged file is not worth another chain of shell calls"
        );

        // Replaced with different bytes: the recorded fingerprint no longer
        // matches, so this one attempt is allowed.
        std::fs::write(&path, b"not a png, but different bytes").unwrap();
        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 1, "a changed source is retried");

        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(
            take_decode_attempts(),
            0,
            "and the new failure is remembered too"
        );
    }

    /// With nothing to fingerprint there is no change to watch for, so the
    /// suppression expires instead of lasting the whole session.
    #[test]
    fn an_unfingerprinted_failure_expires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.exe").to_string_lossy().to_string();
        let cache = IconCache::default().with_no_icon_retry(Duration::from_millis(30));
        take_decode_attempts();

        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 1);
        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 0);

        std::thread::sleep(Duration::from_millis(60));
        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 1, "the window has passed");
    }

    /// "Clear Icon Cache" is the escape hatch a stuck failure needs.
    #[test]
    fn clearing_the_cache_forgets_failures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stuck.exe").to_string_lossy().to_string();
        let cache = IconCache::default();
        take_decode_attempts();

        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 1);
        cache.clear_all();
        assert!(cache.png_bytes(&path).is_none());
        assert_eq!(take_decode_attempts(), 1, "cleared, so it tries again");
    }

    #[test]
    fn package_family_parses_apps_folder_identity() {
        assert_eq!(
            package_family(r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
            Some(String::from("Microsoft.WindowsTerminal_8wekyb3d8bbwe"))
        );
        assert_eq!(package_family(r"C:\Windows\System32\notepad.exe"), None);
    }

    #[test]
    fn package_directory_cache_ignores_missing_directories() {
        remember_package_dirs(
            "nex-test-missing-family",
            &[PathBuf::from(r"C:\nex-icon-test-missing-package")],
        );
        assert_eq!(cached_package_dirs("nex-test-missing-family"), None);
    }

    /// A family that resolves nowhere keeps that answer, so the three callers per
    /// cold icon (prefetch warm-up, fingerprint, logo) share one lookup instead of
    /// repeating the scan - and, before CIQ-259, the interpreter start - each time.
    #[test]
    fn a_family_that_resolves_nowhere_remembers_it() {
        let family = "nex-test-absent-family_8wekyb3d8bbwe";
        assert_eq!(cached_package_dirs(family), None, "nothing is cached yet");
        assert!(resolve_package_dirs(family).is_empty());
        assert_eq!(
            cached_package_dirs(family),
            Some(Vec::new()),
            "the miss itself must be remembered"
        );
        // And the remembered miss is what the second and third caller see.
        assert!(resolve_package_dirs(family).is_empty());
    }

    /// CIQ-259 removed the hidden `Get-AppxPackage` fallback from this path. The
    /// needle is assembled at runtime so this assertion does not match itself, and
    /// it targets the spawn rather than the name, so prose may still say what the
    /// module must not do.
    #[test]
    fn the_packaged_icon_path_starts_no_interpreter() {
        let source = include_str!("icons.rs");
        let needle = ["Command::new(\"", "power", "shell.exe\","].concat();
        assert!(
            !source.contains(&needle),
            "icon extraction must not spawn an interpreter: it runs on the prefetch \
             thread, serves every row, and cannot be given a timeout"
        );
    }

    /// Head/tail split contract with `shim::set_results`: rows
    /// `[..8]` are prioritized before `[8..]` by the prefetch thread.
    /// A 12-row batch must split into an 8-row head and a 4-row tail.
    #[test]
    fn viewport_split_covers_whole_batch() {
        const VIEWPORT_ROWS: usize = 8;
        let rows: Vec<OverlayRow> = (0..12)
            .map(|i| OverlayRow {
                role: crate::overlay::model::OverlayRowRole::Item,
                result_index: Some(i),
                kind: "app".into(),
                title: format!("t{i}"),
                path: String::new(),
                url: None,
                icon_path: format!("C:\\app{i}.exe"),
                clipboard_thumbnail: None,
                clipboard_preview: None,
                tile_size: None,
                command_kind: String::new(),
                launch_count: 0,
                last_launched_at: 0,
            })
            .collect();
        let head_end = VIEWPORT_ROWS.min(rows.len());
        let tail: &[OverlayRow] = if rows.len() > VIEWPORT_ROWS {
            &rows[VIEWPORT_ROWS..]
        } else {
            &[]
        };
        assert_eq!(head_end, 8);
        assert_eq!(tail.len(), 4);
        assert_eq!(rows[..head_end].len() + tail.len(), rows.len());
    }

    #[test]
    fn missing_file_returns_none() {
        let cache = IconCache::default();
        let path = std::env::temp_dir().join("nex-no-such-icon-99999.png");
        assert!(cache
            .png_bytes(path.to_string_lossy().as_ref())
            .is_none());
    }

    #[test]
    fn a_data_uri_is_encoded_once_per_icon() {
        // The tail rules are where a hand-rolled base64 encoder breaks.
        assert_eq!(data_uri(b"abc"), "data:image/png;base64,YWJj");
        assert_eq!(data_uri(b"ab"), "data:image/png;base64,YWI=");
        assert_eq!(data_uri(b"a"), "data:image/png;base64,YQ==");
        assert_eq!(data_uri(b""), "data:image/png;base64,");

        // Non-blocking: an undecoded icon is skipped, not decoded here.
        let cache = IconCache::default();
        assert!(cache.data_uri_cached("").is_none());
        assert!(cache
            .data_uri_cached(r"C:\nex-icon-test-missing-c.ico")
            .is_none());

        // And a warm icon hands back the same string without re-encoding.
        let png = rgba_to_png(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([10, 20, 30, 255]),
        ))
        .expect("png encode");
        let path = std::env::temp_dir().join("nex-data-uri-test.png");
        std::fs::write(&path, &png).expect("write test png");
        let key = path.to_string_lossy().to_string();
        assert!(cache.png_bytes(&key).is_some());
        let first = cache.data_uri_cached(&key).expect("uri");
        let second = cache.data_uri_cached(&key).expect("uri");
        assert!(Arc::ptr_eq(&first, &second), "second call re-encoded");
        let _ = std::fs::remove_file(&path);
    }

    fn write_test_png(path: &std::path::Path, rgb: [u8; 3]) -> Vec<u8> {
        let png = rgba_to_png(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([rgb[0], rgb[1], rgb[2], 255]),
        ))
        .expect("png encode");
        std::fs::write(path, &png).expect("write test png");
        png
    }

    #[test]
    fn memory_miss_is_served_from_disk_when_source_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("icon.png");
        write_test_png(&source, [1, 2, 3]);
        let key = source.to_string_lossy().to_string();
        let fp = source_fingerprint(&key).expect("plain files fingerprint");

        // Plant a recognizable entry: a hit must return it untouched.
        let marker = rgba_to_png(image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 255])))
            .unwrap();
        let cache = IconCache::new(4, 60_000).with_disk_cache_at(&dir.path().join("cache"));
        cache.disk.as_ref().unwrap().store(&key, fp, &marker);
        assert_eq!(cache.png_bytes(&key).unwrap().as_slice(), marker.as_slice());

        // A fresh process (empty memory tier) reuses the persisted decode.
        let restarted = IconCache::new(4, 60_000).with_disk_cache_at(&dir.path().join("cache"));
        assert!(restarted.png_bytes_cached(&key).is_none());
        assert_eq!(restarted.png_bytes(&key).unwrap().as_slice(), marker.as_slice());
    }

    #[test]
    fn changed_source_is_re_extracted_not_served_stale() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("icon.png");
        write_test_png(&source, [1, 2, 3]);
        let key = source.to_string_lossy().to_string();
        let cache = IconCache::new(4, 60_000).with_disk_cache_at(&dir.path().join("cache"));
        let first = cache.png_bytes(&key).unwrap();
        assert!(cache.has_fresh(&key));

        write_test_png(&source, [200, 100, 50]);
        let file = std::fs::File::options().write(true).open(&source).unwrap();
        file.set_modified(std::time::SystemTime::now() + Duration::from_secs(10))
            .unwrap();
        // Age the memory entry past the revalidation window.
        if let Ok(mut inner) = cache.inner.lock() {
            let entry = inner.png.get_mut(&cache_key(&key)).unwrap();
            entry.verified_at = Instant::now() - REVALIDATE_INTERVAL - Duration::from_millis(1);
        }
        assert!(!cache.has_fresh(&key), "changed source must evict");
        assert!(cache.png_bytes_cached(&key).is_none());
        let second = cache.png_bytes(&key).unwrap();
        assert_ne!(first, second, "disk entry for the old source rejected");
    }

    /// Plain PNG sources at distinct paths, so each one is its own entry.
    #[cfg(feature = "gpui-panel")]
    fn gpui_test_icons(dir: &std::path::Path, count: usize) -> Vec<String> {
        (0..count)
            .map(|index| {
                let path = dir.join(format!("icon-{index}.png"));
                write_test_png(&path, [index as u8, 20, 30]);
                path.to_string_lossy().to_string()
            })
            .collect()
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_batch_load_decodes_then_reuses_disk() {
        let dir = tempfile::tempdir().unwrap();
        let paths = gpui_test_icons(dir.path(), 2);
        let missing = dir.path().join("missing.png").to_string_lossy().to_string();
        let cache = IconCache::new(8, 60_000).with_disk_cache_at(&dir.path().join("cache"));
        assert!(
            cache.png_bytes_cached(&paths[0]).is_none(),
            "cold before the load"
        );

        let mut wanted = paths.clone();
        wanted.push(missing.clone());
        let loaded = cache.load_batch_off_thread(&wanted);
        assert_eq!(loaded.len(), 3, "one answer per requested path, in order");
        assert_eq!(loaded[0].0, paths[0]);
        assert!(loaded[0].1.is_some() && loaded[1].1.is_some());
        assert!(loaded[2].1.is_none(), "a missing source loads nothing");
        // The batch fills the memory tier the GPUI view reads from.
        assert!(cache.png_bytes_cached(&paths[0]).is_some());

        // A new process starts cold in memory and is served from disk.
        let restarted = IconCache::new(8, 60_000).with_disk_cache_at(&dir.path().join("cache"));
        let again = restarted.load_batch_off_thread(&paths[..1]);
        assert_eq!(again[0].1.as_deref(), loaded[0].1.as_deref());
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_removal_epoch_moves_only_when_entries_leave() {
        let dir = tempfile::tempdir().unwrap();
        let paths = gpui_test_icons(dir.path(), 3);
        let cache = IconCache::new(2, 60_000);
        let start = cache.removal_epoch();

        cache.png_bytes(&paths[0]).unwrap();
        cache.png_bytes(&paths[1]).unwrap();
        assert_eq!(
            cache.removal_epoch(),
            start,
            "filling the LRU removes nothing"
        );
        // Re-reading a held entry is not a removal either.
        cache.png_bytes(&paths[0]).unwrap();
        assert_eq!(cache.removal_epoch(), start);
        // `holds` is not a use: paths[1] stays least recently used.
        assert!(cache.holds(&paths[1]));

        // Capacity 2: a third icon evicts the least recently used one.
        cache.png_bytes(&paths[2]).unwrap();
        let evicted = cache.removal_epoch();
        assert_ne!(evicted, start, "an LRU eviction is a removal");
        assert!(!cache.holds(&paths[1]));
        assert!(cache.holds(&paths[0]) && cache.holds(&paths[2]));

        // Warm-release keeps the most recent entry and drops the other.
        cache.retain_recent(1);
        let retained = cache.removal_epoch();
        assert_ne!(retained, evicted);
        assert!(cache.holds(&paths[2]) && !cache.holds(&paths[0]));
        // Nothing left to drop: no change.
        cache.retain_recent(1);
        assert_eq!(cache.removal_epoch(), retained);

        cache.clear();
        assert_ne!(cache.removal_epoch(), retained);
        assert!(!cache.holds(&paths[2]));
        assert!(!cache.holds(""));
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_idle_trim_moves_the_removal_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = gpui_test_icons(dir.path(), 1);
        // Idle window of 0 ms: everything touched before now is stale.
        let cache = IconCache::new(4, 0);
        cache.png_bytes(&paths[0]).unwrap();
        let before = cache.removal_epoch();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(cache.trim_unused(), 1);
        assert_ne!(cache.removal_epoch(), before);
        assert!(!cache.holds(&paths[0]));
    }

    #[test]
    fn clear_resets_cache() {
        let cache = IconCache::new(4, 60_000);
        let _ = cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    fn trim_unused_returns_count_of_evicted() {
        let cache = IconCache::new(4, 0);
        let evicted = cache.trim_unused();
        assert_eq!(evicted, 0);
    }

    fn alpha_bounds(image: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = image.dimensions();
        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = 0;
        let mut max_y = 0;
        let mut found = false;
        for y in 0..h {
            for x in 0..w {
                if image.get_pixel(x, y)[3] > 8 {
                    found = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        found.then_some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1))
    }

    #[test]
    fn normalizing_transparent_icons_preserves_color_on_light_and_dark() {
        let ink = [202, 77, 41];
        let fixture = |side, hidden: [u8; 3]| {
            let source = image::RgbaImage::from_fn(side, side, |x, y| {
                if x <= y {
                    image::Rgba([ink[0], ink[1], ink[2], 255])
                } else {
                    image::Rgba([hidden[0], hidden[1], hidden[2], 0])
                }
            });
            image::load_from_memory(&normalize_to_square_png(source).unwrap())
                .unwrap().into_rgba8()
        };
        // Include both high-resolution reduction and legacy native enlargement.
        for side in [256, 32] {
            let result = fixture(side, [0, 255, 0]);
            assert_eq!(result, fixture(side, [0, 0, 0]));
            assert_eq!(result.dimensions(), (TARGET_ICON_SIZE, TARGET_ICON_SIZE));
            assert!(result.pixels().any(|p| (32..=223).contains(&p[3])));
            for p in result.pixels().filter(|p| p[3] > 0) {
                for bg in [18_u32, 250] {
                    let a = u32::from(p[3]);
                    let over = |c: u8| (u32::from(c) * a + bg * (255 - a) + 127) / 255;
                    for (color, expected) in p.0[..3].iter().zip(ink) {
                        assert!(over(*color).abs_diff(over(expected)) <= 1,
                            "{side}px {p:?} over {bg}: constant edge color shifted");
                    }
                }
            }
        }
    }

    #[test]
    fn gdi_converts_real_alpha_once_and_keeps_legacy_mask_recovery() {
        let mut native = [100, 37, 10, 128, 9, 8, 7, 255, 0, 0, 0, 0];
        recover_gdi_alpha(&mut native);
        assert_eq!(native, [199, 74, 20, 128, 9, 8, 7, 255, 0, 0, 0, 0]);
        let mut legacy = [100, 37, 10, 0, 0, 0, 0, 0];
        recover_gdi_alpha(&mut legacy);
        assert_eq!(legacy, [100, 37, 10, 100, 0, 0, 0, 0]);
    }

    #[test]
    fn shell_bitmap_ignores_invisible_payload_when_identifying_straight_color() {
        let mut premul = [100, 37, 10, 128, 0, 255, 0, 0];
        straighten_shell_bitmap(&mut premul);
        assert_eq!(premul, [199, 74, 20, 128, 0, 0, 0, 0]);
        let mut straight = [200, 74, 20, 128, 0, 0, 0, 0];
        straighten_shell_bitmap(&mut straight);
        assert_eq!(straight, [200, 74, 20, 128, 0, 0, 0, 0]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_icon_resource_and_shell_bitmap_preserve_partial_alpha_color() {
        // A real ICO with one 256px PNG image. Both Windows extractors should
        // preserve the same color in the translucent interior as the opaque
        // border. Only this temporary icon is opened, never an installed app.
        let source = image::RgbaImage::from_fn(256, 256, |x, y| {
            let a = if (64..192).contains(&x) && (64..192).contains(&y) { 128 } else { 255 };
            image::Rgba([201, 77, 39, a])
        });
        let png = rgba_to_png(source).unwrap();
        let mut ico = vec![0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0];
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coverage.ico");
        std::fs::write(&path, ico).unwrap();
        let path = path.to_str().unwrap();
        ensure_worker_com_initialized();
        for (label, result) in [
            ("HICON/DrawIconEx", private_extract_icons_png(path)),
            ("shell HBITMAP", shell_item_image_factory_png(path)),
        ] {
            let result = result.unwrap_or_else(|| panic!("failed to extract {label} test icon"));
            let image = image::load_from_memory(&result).unwrap().into_rgba8();
            // Shell images can include padding. Find the fixture's flat interior
            // rather than requiring identical shell geometry across Windows versions.
            let matches = image.pixels().filter(|p| {
                p[3].abs_diff(128) <= 2
                    && p[0].abs_diff(201) <= 3 && p[1].abs_diff(77) <= 3 && p[2].abs_diff(39) <= 3
            }).count();
            assert!(matches >= 16, "{label}: partial alpha darkened or over-brightened");
        }
    }

    #[test]
    fn normalized_cache_does_not_reuse_v4_and_restarts_warm() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("icon.png");
        let root = dir.path().join("cache");
        write_test_png(&source, [81, 95, 140]);
        let key = source.to_string_lossy().into_owned();
        let fp = source_fingerprint(&key).unwrap();
        // Give the v4 entry even the *current* fingerprint; the directory
        // version alone must still keep the stale pixels out.
        let stale = rgba_to_png(image::RgbaImage::from_pixel(1, 1, image::Rgba([9; 4]))).unwrap();
        let old = IconDiskCache::new(&root, "v4", 0);
        old.store(&key, fp, &stale);
        assert_eq!(old.load(&key, fp).as_ref(), Some(&stale));
        take_decode_attempts();
        let cache = IconCache::new(4, 60_000).with_disk_cache_at(&root);
        let fresh = cache.png_bytes(&key).unwrap();
        assert_ne!(&*fresh, &stale);
        assert_eq!(take_decode_attempts(), 1);
        assert!(!root.join("v4").exists());
        assert!(Arc::ptr_eq(&cache.png_bytes(&key).unwrap(), &fresh));
        let restarted = IconCache::new(4, 60_000).with_disk_cache_at(&root);
        assert_eq!(restarted.png_bytes(&key).as_deref(), Some(&*fresh));
        assert_eq!(take_decode_attempts(), 0, "no repeated extraction on warm hits");
    }

    #[test]
    fn light_variant_aliases_unpaired_icon_without_extra_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let path = temp_png(dir.path());
        let cache = IconCache::default();
        take_decode_attempts();
        let dark = cache.png_bytes_variant(&path, IconVariant::Dark).unwrap();
        let light = cache.png_bytes_variant(&path, IconVariant::Light).unwrap();
        assert!(Arc::ptr_eq(&dark, &light));
        assert_eq!(take_decode_attempts(), 1);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn vendor_chatgpt_assets_produce_dark_and_light_variants() {
        let dir = tempfile::tempdir().unwrap();
        let resources = dir.path().join("resources");
        std::fs::create_dir_all(&resources).unwrap();
        write_test_png(&resources.join("chatgpt-app-dark.ico"), [255, 255, 255]);
        write_test_png(&resources.join("chatgpt-app-light.ico"), [0, 0, 0]);
        let exe = dir.path().join("chatgpt.exe");
        let (dark, light) = vendor_asset_icon_pair(&exe.to_string_lossy()).expect("vendor pair");
        let light = light.expect("distinct light variant");
        assert_ne!(dark, light);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn packaged_assets_select_dark_and_light_unplated_variants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("WindowsApps").join("Fake.App_abc123__pub");
        let assets = root.join("Assets");
        std::fs::create_dir_all(&assets).unwrap();
        write_test_png(
            &assets.join("Square44x44Logo.targetsize-256_altform-unplated.png"),
            [255, 255, 255],
        );
        write_test_png(
            &assets.join("Square44x44Logo.targetsize-256_altform-lightunplated.png"),
            [0, 0, 0],
        );
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        let exe = app.join("fake.exe");
        let (dark, light) = package_logo_pair(&exe.to_string_lossy()).expect("package pair");
        let light = light.expect("distinct light variant");
        assert_ne!(dark, light);
    }

    #[test]
    fn opaque_icon_resize_matches_original_lanczos_bytes() {
        let src = image::RgbaImage::from_fn(256, 256, |x,y| {
            image::Rgba([x as u8, y as u8, (x ^ y) as u8, 255])
        });
        let expected = image::imageops::resize(&src, 64, 64, image::imageops::FilterType::Lanczos3);
        let result = image::load_from_memory(&normalize_to_square_png(src).unwrap())
            .unwrap().into_rgba8();
        assert_eq!(result, expected);
    }

    #[test]
    fn small_native_icon_is_not_upscaled_by_decoder() {
        let mut image = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
        for y in 4..28 {
            for x in 4..28 {
                image.put_pixel(x, y, image::Rgba([255, 0, 0, 255]));
            }
        }
        let png = normalize_to_square_png(image).expect("normalization should encode");
        let decoded = image::load_from_memory(&png).expect("normalized PNG should decode").into_rgba8();
        let target = TARGET_ICON_SIZE;
        assert_eq!(decoded.dimensions(), (target, target));
        let (_, _, width, height) = alpha_bounds(&decoded).expect("tiny artwork should remain visible");
        assert!(
            width >= target * 3 / 4 && height >= target * 3 / 4,
            "tiny source should fill normalized canvas"
        );
    }

    #[test]
    fn padded_high_resolution_icon_is_cropped_without_stretching() {
        let mut image = image::RgbaImage::from_pixel(600, 600, image::Rgba([0, 0, 0, 0]));
        for y in 228..372 {
            for x in 203..396 {
                image.put_pixel(x, y, image::Rgba([0, 128, 255, 255]));
            }
        }
        let png = normalize_to_square_png(image).expect("normalization should encode");
        let decoded = image::load_from_memory(&png).expect("normalized PNG should decode").into_rgba8();
        assert_eq!(decoded.dimensions(), (TARGET_ICON_SIZE, TARGET_ICON_SIZE));
        let (_, _, width, height) = alpha_bounds(&decoded).expect("artwork should remain visible");
        assert!(width > height, "wide logo must remain wide after normalization");
        assert!(width as f32 / height as f32 > 1.2);
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn packaged_terminal_logo_uses_high_resolution_asset_when_available() {
        let path = r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App";
        let Some(png) = package_logo_png(path) else {
            eprintln!("SKIP: Windows Terminal package is not installed");
            return;
        };
        let image = image::load_from_memory(&png)
            .expect("package logo output should be valid PNG")
            .into_rgba8();
        assert_eq!(image.dimensions(), (TARGET_ICON_SIZE, TARGET_ICON_SIZE));
        let (_, _, width, height) = alpha_bounds(&image).expect("package logo should contain artwork");
        assert!(width > height, "Terminal logo should retain its wide artwork ratio");
    }

    #[test]
    #[cfg(target_os = "windows")]
    // A timing comparison, not a correctness check: it asserts the two Windows
    // extraction APIs stay within 3x of each other, which depends on the
    // machine's disk and CPU. It was already failing here at 4.1x before the
    // icon canvas changed, so it stays out of the default suite.
    #[ignore = "timing benchmark; machine-speed dependent"]
    fn bench_icon_extraction_paths() {
        let target = concat!(env!("windir"), "\\System32\\notepad.exe");
        let path = std::path::Path::new(target);
        if !path.exists() {
            eprintln!("SKIP: notepad.exe not found");
            return;
        }

        // COM must be initialized for SHCreateItemFromParsingName.
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0, // COINIT_MULTITHREADED
            );
        }

        use std::time::Instant;

        // Warmup: fill COM caches.
        let _ = shell_item_image_factory_png(target);
        let _ = private_extract_icons_png(target);

        let n = 20;
        let mut siif_times = Vec::with_capacity(n);
        let mut peiw_times = Vec::with_capacity(n);

        for _ in 0..n {
            let t0 = Instant::now();
            let r = shell_item_image_factory_png(target);
            siif_times.push(t0.elapsed().as_micros() as f64);
            assert!(r.is_some(), "IShellItemImageFactory should succeed for notepad.exe");
        }

        for _ in 0..n {
            let t0 = Instant::now();
            let r = private_extract_icons_png(target);
            peiw_times.push(t0.elapsed().as_micros() as f64);
            assert!(r.is_some(), "PrivateExtractIconsW should succeed for notepad.exe");
        }

        fn mean(v: &[f64]) -> f64 { v.iter().sum::<f64>() / v.len() as f64 }
        fn p95(v: &mut [f64]) -> f64 {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let idx = ((v.len() as f64) * 0.95).round() as usize;
            v[idx.min(v.len() - 1)]
        }

        let siif_mean = mean(&siif_times);
        let peiw_mean = mean(&peiw_times);
        let mut siif_sorted = siif_times.clone();
        let mut peiw_sorted = peiw_times.clone();
        let siif_p95 = p95(&mut siif_sorted);
        let peiw_p95 = p95(&mut peiw_sorted);

        eprintln!("── Icon extraction benchmark ({n} iterations each) ──");
        eprintln!("IShellItemImageFactory: mean={siif_mean:.1}µs  p95={siif_p95:.1}µs");

        eprintln!("PrivateExtractIconsW:   mean={peiw_mean:.1}µs  p95={peiw_p95:.1}µs");

        // Assert both paths are in the same ballpark (within 3x of each other)
        let ratio = siif_mean.max(peiw_mean) / siif_mean.min(peiw_mean);
        assert!(ratio < 3.0, "IShellItemImageFactory (mean={siif_mean:.0}µs) vs PrivateExtractIconsW (mean={peiw_mean:.0}µs) differ by {ratio:.1}x — unexpected");
    }
}
#[cfg(test)]
#[cfg(target_os = "windows")]
mod installed_app_probes {
    use super::*;

    fn alpha_bounds(image: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = image.dimensions();
        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = 0;
        let mut max_y = 0;
        let mut found = false;
        for y in 0..h {
            for x in 0..w {
                if image.get_pixel(x, y)[3] > 8 {
                    found = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        if !found { None } else { Some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)) }
    }

    #[test]
    fn probe_common_app_icon_sources() {
        let cases = [
            ("camera", r"shell:AppsFolder\Microsoft.WindowsCamera_8wekyb3d8bbwe!App"),
            ("calculator", r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            ("terminal", r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
            ("photoshop", r"C:\Program Files\Adobe\Adobe Photoshop 2026\Photoshop.exe"),
        ];
        for (label, path) in cases {
            let Some(png) = decode_png(&PathBuf::from(path)) else {
                eprintln!("icon probe [{label}] unavailable: {path}");
                continue;
            };
            let image = image::load_from_memory(&png)
                .expect("icon output should be valid PNG")
                .into_rgba8();
            let bounds = alpha_bounds(&image).expect("icon output must contain visible artwork");
            eprintln!("icon probe [{label}] dims={:?} alpha_bounds={bounds:?} bytes={}", image.dimensions(), png.len());
            assert_eq!(image.dimensions(), (TARGET_ICON_SIZE, TARGET_ICON_SIZE));
        }
    }

    #[test]
    fn probe_remaining_desktop_icon_sources() {
        let cases = [
            ("cloudflare", r"C:\Program Files\Cloudflare\Cloudflare WARP\Cloudflare WARP.exe"),
            ("jpegview", r"C:\Program Files\JPEGView\JPEGView.exe"),
            ("bloodstrike", r"C:\Program Files (x86)\bloodstrike\launcher.exe"),
        ];
        for (label, path) in cases {
            let Some(png) = decode_png(&PathBuf::from(path)) else {
                eprintln!("remaining icon probe [{label}] unavailable: {path}");
                continue;
            };
            let image = image::load_from_memory(&png)
                .expect("icon output should be valid PNG")
                .into_rgba8();
            let bounds = alpha_bounds(&image).expect("icon output must contain visible artwork");
            eprintln!("remaining icon probe [{label}] dims={:?} alpha_bounds={bounds:?} bytes={}", image.dimensions(), png.len());
            assert_eq!(image.dimensions(), (TARGET_ICON_SIZE, TARGET_ICON_SIZE));
            let min_art = TARGET_ICON_SIZE * 3 / 4;
            assert!(
                bounds.2 >= min_art && bounds.3 >= min_art,
                "{label} artwork should not be tiny ({:?} of {TARGET_ICON_SIZE}px)",
                (bounds.2, bounds.3)
            );
        }
    }
}

#[cfg(test)]
mod probe_magnifier {
    use super::*;

    #[test]
    fn probe_magnifier_icon_size() {
        // COM must be initialized for IShellItemImageFactory paths.
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0, // COINIT_MULTITHREADED
            );
        }

        // Build candidate paths.
        let exe_direct = concat!(env!("windir"), "\\System32\\Magnify.exe");

        let mut lnk_candidates: Vec<String> = Vec::new();
        // ProgramData path (shared across users).
        lnk_candidates.push(
            "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Accessories\\Magnifier.lnk"
                .to_string(),
        );
        // Per-user AppData path.
        if let Ok(userprofile) = std::env::var("USERPROFILE") {
            lnk_candidates.push(format!(
                "{userprofile}\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Accessories\\Magnifier.lnk"
            ));
        } else {
            println!("magnifier probe: USERPROFILE env var not set, skipping AppData .lnk");
        }

        let mut paths: Vec<String> = Vec::new();
        paths.push(exe_direct.to_string());
        for lnk in &lnk_candidates {
            paths.push(lnk.clone());
        }

        for path in &paths {
            let exists = std::path::Path::new(path).exists();
            if !exists {
                println!("magnifier probe: path={path} -> file does not exist, skipping");
                continue;
            }

            let pb = PathBuf::from(path);
            match decode_png(&pb) {
                Some(bytes) => {
                    let non_empty = !bytes.is_empty();
                    match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let (w, h) = (img.width(), img.height());
                            println!(
                                "magnifier probe: path={path} png_bytes={} dims={}x{} non_empty={non_empty}",
                                bytes.len(), w, h,
                            );
                        }
                        Err(e) => {
                            println!(
                                "magnifier probe: path={path} png_bytes={} decode_error={e} non_empty={non_empty}",
                                bytes.len(),
                            );
                        }
                    }
                }
                None => {
                    println!("magnifier probe: path={path} -> None");
                }
            }
        }
    }

    /// Content-size hypothesis probe: decode icons, measure non-transparent
    /// bounding box, report how much of the 128x128 canvas is actually used.
    #[test]
    fn probe_content_bbox() {
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0,
            );
        }

        let paths = [
            "shell:AppsFolder\\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\magnify.exe",
            "shell:AppsFolder\\{6D809377-6AF0-444B-8957-A3773F02200E}\\JPEGView\\JPEGView.exe",
            "C:\\Program Files\\JPEGView\\JPEGView.exe",
            "C:\\Windows\\System32\\Magnify.exe",
            "C:\\WINDOWS\\System32\\notepad.exe",
        ];

        for path in &paths {
            let pb = PathBuf::from(path);
            match decode_png(&pb) {
                Some(bytes) => {
                    match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let rgba = img.into_rgba8();
                            let (w, h) = rgba.dimensions();
                            let mut min_x = w;
                            let mut min_y = h;
                            let mut max_x: u32 = 0;
                            let mut max_y: u32 = 0;
                            let mut content_px: u64 = 0;
                            for y in 0..h {
                                for x in 0..w {
                                    let p = rgba.get_pixel(x, y);
                                    if p[3] > 8 {
                                        content_px += 1;
                                        if x < min_x { min_x = x; }
                                        if y < min_y { min_y = y; }
                                        if x > max_x { max_x = x; }
                                        if y > max_y { max_y = y; }
                                    }
                                }
                            }
                            if content_px == 0 {
                                println!(
                                    "bbox probe: path={path} dims={w}x{h} content_bbox=0:0:0:0 content_px=0 pct=0.00"
                                );
                            } else {
                                let bw = max_x - min_x + 1;
                                let bh = max_y - min_y + 1;
                                let total = (w as f64) * (h as f64);
                                let pct = (content_px as f64) / total * 100.0;
                                println!(
                                    "bbox probe: path={path} dims={w}x{h} content_bbox={min_x}:{min_y}:{bw}:{bh} content_px={content_px} pct={pct:.2}"
                                );
                            }
                        }
                        Err(e) => {
                            println!("bbox probe: path={path} decode_error={e}");
                        }
                    }
                }
                None => {
                    println!("bbox probe: path={path} -> None");
                }
            }
        }
    }

    /// Probe normalize_to_square_png: verify sparse glyph icons get
    /// content-aware upscaling (output fill ratio ~90%+), full-bleed
    /// icons (notepad) remain unchanged.
    #[test]
    fn probe_sparse_vs_fullbleed_after_normalize() {
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0,
            );
        }

        let cases: Vec<(&str, &str)> = vec![
            ("magnify", "shell:AppsFolder\\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\magnify.exe"),
            ("jpegview", "shell:AppsFolder\\{6D809377-6AF0-444B-8957-A3773F02200E}\\JPEGView\\JPEGView.exe"),
            ("notepad", "C:\\Windows\\System32\\notepad.exe"),
        ];

        // Helper: scan image, return (fill_pct, core_bbox_w, core_bbox_h, core_fill_pct)
        fn scan_icon(rgba: &image::RgbaImage) -> (f64, f64, Option<(u32,u32,u32,u32)>) {
            let (w, h) = rgba.dimensions();
            let total = (w * h) as f64;
            let mut content_px: u64 = 0;
            let mut min_x = w; let mut min_y = h;
            let mut max_x: u32 = 0; let mut max_y: u32 = 0;
            let mut core_px: u64 = 0;
            let mut cmin_x = w; let mut cmin_y = h;
            let mut cmax_x: u32 = 0; let mut cmax_y: u32 = 0;
            for y in 0..h {
                for x in 0..w {
                    let a = rgba.get_pixel(x, y)[3];
                    if a > 8 {
                        content_px += 1;
                        if x < min_x { min_x = x; }
                        if y < min_y { min_y = y; }
                        if x > max_x { max_x = x; }
                        if y > max_y { max_y = y; }
                    }
                    if a > 128 {
                        core_px += 1;
                        if x < cmin_x { cmin_x = x; }
                        if y < cmin_y { cmin_y = y; }
                        if x > cmax_x { cmax_x = x; }
                        if y > cmax_y { cmax_y = y; }
                    }
                }
            }
            let fill_pct = content_px as f64 / total * 100.0;
            if core_px > 0 && cmax_x >= cmin_x && cmax_y >= cmin_y {
                let bw = cmax_x - cmin_x + 1;
                let bh = cmax_y - cmin_y + 1;
                let core_area = (bw as f64) * (bh as f64);
                let core_fill = core_px as f64 / core_area * 100.0;
                (fill_pct, core_fill, Some((cmin_x, cmin_y, bw, bh)))
            } else {
                (fill_pct, 0.0, None)
            }
        }

        for (label, path) in &cases {
            let pb = PathBuf::from(path);
            let Some(raw_bytes) = decode_png(&pb) else {
                println!("normalize probe [{label}]: path={path} -> decode_png returned None, skipping");
                continue;
            };
            let Ok(img) = image::load_from_memory(&raw_bytes) else {
                println!("normalize probe [{label}]: image decode failed, skipping");
                continue;
            };
            let rgba = img.into_rgba8();

            let (before_fill, before_core_fill, before_bbox) = scan_icon(&rgba);
            let (w, h) = rgba.dimensions();
            match before_bbox {
                Some((_bx, _by, bw, bh)) => {
                    println!("normalize probe [{label}] BEFORE: dims={w}x{h} fill={before_fill:.2}% core_bbox={bw}x{bh} core_fill={before_core_fill:.2}%");
                }
                None => {
                    println!("normalize probe [{label}] BEFORE: dims={w}x{h} fill={before_fill:.2}% (no core content)");
                }
            }

            let Some(normalized) = normalize_to_square_png(rgba) else {
                println!("normalize probe [{label}]: normalize_to_square_png returned None");
                continue;
            };

            let norm_img = image::load_from_memory(&normalized).expect("normalized PNG decodes");
            let norm_rgba = norm_img.into_rgba8();
            let (nw, nh) = norm_rgba.dimensions();
            let (after_fill, after_core_fill, after_bbox) = scan_icon(&norm_rgba);
            match after_bbox {
                Some((_bx, _by, bw, bh)) => {
                    println!("normalize probe [{label}]  AFTER: dims={nw}x{nh} fill={after_fill:.2}% core_bbox={bw}x{bh} core_fill={after_core_fill:.2}% png_bytes={}", normalized.len());
                }
                None => {
                    println!("normalize probe [{label}]  AFTER: dims={nw}x{nh} fill={after_fill:.2}% (no core content) png_bytes={}", normalized.len());
                }
            }
        }
    }

    /// Stage probe: factory vs SHGetFileInfo fallback for sparse shell items.
    /// Regression: the sparse factory bitmap must be rejected so the
    /// chain serves the dense fallback.
    #[test]
    fn probe_mssettings_page_icons() {
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0,
            );
        }
        for uri in ["ms-settings:display", "ms-settings:bluetooth", "ms-settings:windowsupdate"] {
            match shell_item_image_factory_png(uri) {
                Some(bytes) => match image::load_from_memory(&bytes) {
                    Ok(img) => {
                        let rgba = img.into_rgba8();
                        let (w, h) = rgba.dimensions();
                        let total = (w * h) as f64;
                        let content = rgba.pixels().filter(|p| p[3] > 8).count() as f64;
                        println!(
                            "mssettings probe [{uri}]: dims={w}x{h} fill={:.1}% bytes={}",
                            content / total * 100.0,
                            bytes.len(),
                        );
                    }
                    Err(e) => println!("mssettings probe [{uri}]: decode failed: {e}"),
                },
                None => println!("mssettings probe [{uri}]: None"),
            }
        }
    }

    /// Every catalog page renders a present, canvas-filling glyph (official
    /// file font or Segoe fallback — no tofu, no blanks).
    #[test]
    fn probe_settings_catalog_renders() {
        for page in crate::settings_catalog::SETTINGS_PAGES {
            let uri = page.uri;
            match settings_glyph_png(uri) {
                Some(bytes) => match image::load_from_memory(&bytes) {
                    Ok(img) => {
                        let rgba = img.into_rgba8();
                        let (w, h) = rgba.dimensions();
                        assert_eq!(
                            (w, h),
                            (TARGET_ICON_SIZE, TARGET_ICON_SIZE),
                            "settings {uri}"
                        );
                        let total = (w * h) as f64;
                        let content = rgba.pixels().filter(|p| p[3] > 8).count() as f64;
                        assert!(
                            content / total > 0.02,
                            "settings {uri} glyph present"
                        );
                    }
                    Err(e) => panic!("settings {uri} PNG must decode: {e}"),
                },
                None => panic!("settings {uri} must render"),
            }
        }
    }

    /// Proves the private SettingsIcons install resolves by family name
    /// (not a system font — see Fonts registry). The render path uses
    /// the same verify-then-select logic.
    #[test]
    fn probe_settings_icons_private_install() {
        ensure_settings_icons_installed();
        unsafe {
            use windows_sys::Win32::Graphics::Gdi::{
                CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, GetTextFaceW,
                SelectObject,
            };
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            assert!(!hdc.is_null());
            let name: Vec<u16> = "Settings Fluent Icons"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let hfont = CreateFontW(
                -96, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 4, 0, name.as_ptr(),
            );
            assert!(!hfont.is_null());
            let old = SelectObject(hdc, hfont as _);
            let mut face = [0u16; 64];
            let len = GetTextFaceW(hdc, face.len() as i32, face.as_mut_ptr());
            SelectObject(hdc, old);
            DeleteObject(hfont as _);
            DeleteDC(hdc);
            let mut got = &face[..len.max(0) as usize];
            if got.last() == Some(&0) {
                got = &got[..got.len() - 1];
            }
            let face_name = String::from_utf16_lossy(got);
            assert_eq!(face_name, "Settings Fluent Icons");
        }
    }

    /// Stage probe: factory vs SHGetFileInfo fallback for sparse shell items.
    /// Regression: the sparse factory bitmap must be rejected so the
    /// chain serves the dense fallback.
    #[test]
    fn probe_sparse_fallback_stages() {
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0,
            );
        }
        let path = "shell:AppsFolder\\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\magnify.exe";
        // Factory must reject the sparse bitmap...
        let factory = shell_item_image_factory_png(path);
        println!(
            "stage probe [factory]: {}",
            factory.as_ref().map(|b| format!("SERVED {} bytes (BUG)", b.len())).unwrap_or_else(|| "None (rejected)".into())
        );
        assert!(factory.is_none(), "factory must reject the sparse magnifier bitmap");
        // ...so the chain serves the dense SHGetFileInfo fallback.
        // (Direct fallback calls are probed print-only: first-call shell
        // namespace warmup makes them flaky outside the chain order.)
        let chained = decode_png(&PathBuf::from(path));
        match chained {
            Some(bytes) => match image::load_from_memory(&bytes) {
                Ok(img) => {
                    let rgba = img.into_rgba8();
                    let (w, h) = rgba.dimensions();
                    let total = (w * h) as f64;
                    let content = rgba.pixels().filter(|p| p[3] > 8).count() as f64;
                    let fill = content / total * 100.0;
                    println!("stage probe [fullchain]: dims={w}x{h} fill={fill:.1}% bytes={}", bytes.len());
                    assert!(fill >= 45.0, "chain must serve dense art, got {fill:.1}%");
                }
                Err(e) => panic!("chain PNG must decode: {e}"),
            },
            None => panic!("chain must serve the fallback icon"),
        }
    }

    #[test]
    fn sparse_guard_keeps_small_dense_natives() {
        let full = |w: u32, h: u32| {
            image::RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255]))
        };
        // 32px dense file icon: exempt, renders crisp at CSS size.
        assert!(!is_sparse_bitmap(&full(32, 32)));
        // 128px sparse glyph: rejected, chain falls through.
        let mut sparse = image::RgbaImage::from_pixel(128, 128, image::Rgba([0, 0, 0, 0]));
        for y in 52..76 {
            for x in 52..76 {
                sparse.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        assert!(is_sparse_bitmap(&sparse));
        // 128px dense icon: kept.
        assert!(!is_sparse_bitmap(&full(128, 128)));
    }

    #[test]
    fn probe_jpegview_and_missing() {
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                0,
            );
        }

        let candidates = vec![
            "C:\\Program Files\\JPEGView\\JPEGView.exe".to_string(),
            "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\JPEGView\\JPEGView.lnk"
                .to_string(),
            "C:\\Windows\\System32\\nonexistent_nex_probe.lnk".to_string(),
        ];

        for path in &candidates {
            let exists = std::path::Path::new(path).exists();
            if !exists {
                println!("jpegview probe: path={path} -> file does not exist, testing fallback");
            }
            let pb = PathBuf::from(path);
            match decode_png(&pb) {
                Some(bytes) => {
                    let non_empty = !bytes.is_empty();
                    match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let (w, h) = (img.width(), img.height());
                            println!(
                                "jpegview probe: path={path} png_bytes={} dims={}x{} non_empty={non_empty}",
                                bytes.len(), w, h,
                            );
                        }
                        Err(e) => {
                            println!(
                                "jpegview probe: path={path} png_bytes={} decode_error={e} non_empty={non_empty}",
                                bytes.len(),
                            );
                        }
                    }
                }
                None => {
                    println!("jpegview probe: path={path} -> None");
                }
            }
        }
    }
}
