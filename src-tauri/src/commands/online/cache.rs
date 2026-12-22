//! 仅管理 online_cache 顶层由 PixOwO 生成的文件。归档、断点和工作目录不参与。
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::error::AppResult;

#[derive(
    Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Avatar,
    Thumbnail,
    Preview,
    Original,
    Animation,
    Legacy,
}

impl Kind {
    pub fn from_url(url: &str) -> Self {
        let path = url.split('?').next().unwrap_or(url);
        if path.contains("/user-profile/")
            || path.contains("/profile/")
            || path.contains("/no_profile")
        {
            Self::Avatar
        } else if path.contains("/img-original/") {
            Self::Original
        } else if path.contains("/img-master/") && !path.contains("/c/") {
            Self::Preview
        } else {
            Self::Thumbnail
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Avatar => "avatar-",
            Self::Thumbnail => "thumb-",
            Self::Preview => "large-",
            Self::Original => "original-",
            Self::Animation => "ugoira-",
            Self::Legacy => "",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        let (stem, ext) = name.rsplit_once('.')?;
        if !matches!(ext, "jpg" | "jpeg" | "png" | "webp" | "gif") {
            return None;
        }
        if let Some(id) = stem.strip_prefix("ugoira-") {
            return (ext == "gif"
                && id.bytes().all(|c| c.is_ascii_digit())
                && id.parse::<i64>().ok()? > 0)
                .then_some(Self::Animation);
        }
        [
            Self::Avatar,
            Self::Thumbnail,
            Self::Preview,
            Self::Original,
            Self::Legacy,
        ]
        .into_iter()
        .find(|kind| {
            stem.strip_prefix(kind.prefix())
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        })
    }
}

#[derive(Default, Debug, serde::Serialize)]
pub struct Usage {
    bytes: u64,
    files: u64,
}

#[derive(Default, Debug, serde::Serialize)]
pub struct Stats {
    #[serde(flatten)]
    total: Usage,
    categories: BTreeMap<Kind, Usage>,
}

struct Entry {
    name: String,
    kind: Kind,
    path: PathBuf,
    used: SystemTime,
    bytes: u64,
}

fn scan(dir: &Path) -> AppResult<Vec<Entry>> {
    let listing = match fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut files = Vec::new();
    for item in listing {
        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        let Some(kind) = Kind::parse(&name) else {
            continue;
        };
        let meta = item.metadata()?;
        if !meta.is_file() || meta.is_symlink() {
            continue;
        }
        files.push(Entry {
            name,
            kind,
            path: item.path(),
            used: meta.modified()?,
            bytes: meta.len(),
        });
    }
    Ok(files)
}

#[derive(Default)]
pub struct Cache {
    pub limit: Option<u64>,
    // 首次读取和手动操作时校准，普通写入只更新总量。
    bytes: Option<u64>,
    epochs: BTreeMap<Kind, u64>,
    // 交给 WebView 后到下一次访问批次之间，不能让并行清理删除刚返回的文件。
    handing_off: BTreeMap<String, Instant>,
}

impl Cache {
    pub fn handoff(&mut self, path: &Path) -> String {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.handing_off.insert(name.to_owned(), Instant::now());
        }
        path.to_string_lossy().into_owned()
    }

    fn expire_handoffs(&mut self) {
        self.handing_off
            .retain(|_, time| time.elapsed().as_secs() < 30);
    }

    pub fn epoch(&self, kind: Kind) -> u64 {
        self.epochs.get(&kind).copied().unwrap_or_default()
    }

    pub fn published(&mut self, old: u64, new: u64) {
        if let Some(bytes) = self.bytes.as_mut() {
            *bytes = bytes.saturating_sub(old).saturating_add(new);
        }
    }

    pub fn inspect(
        &mut self,
        dir: &Path,
        clear: bool,
        category: Option<Kind>,
        active: &HashSet<String>,
    ) -> AppResult<Stats> {
        self.expire_handoffs();
        let files = scan(dir)?;
        if clear {
            for kind in [
                Kind::Thumbnail,
                Kind::Preview,
                Kind::Original,
                Kind::Animation,
                Kind::Avatar,
                Kind::Legacy,
            ] {
                if category.is_none_or(|k| k == kind) {
                    *self.epochs.entry(kind).or_default() += 1;
                }
            }
        }
        let mut stats = Stats::default();
        let mut failure = None;
        for f in files {
            if clear
                && category.is_none_or(|k| k == f.kind)
                && !active.contains(&f.name)
                && !self.handing_off.contains_key(&f.name)
            {
                match fs::remove_file(&f.path) {
                    Ok(()) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => failure = Some(e),
                }
            }
            let group = stats.categories.entry(f.kind).or_default();
            group.bytes += f.bytes;
            group.files += 1;
            stats.total.bytes += f.bytes;
            stats.total.files += 1;
        }
        self.bytes = Some(stats.total.bytes);
        if let Some(error) = failure {
            return Err(error.into());
        }
        Ok(stats)
    }

    // 前端合并同一批访问。只接受缓存文件名，禁止任意路径和链接。
    pub fn maintain(
        &mut self,
        dir: &Path,
        limit: u64,
        active: &HashSet<String>,
        touched: Vec<String>,
    ) -> AppResult<Vec<String>> {
        self.expire_handoffs();
        for name in touched {
            self.handing_off.remove(&name);
            if Kind::parse(&name).is_none() {
                continue;
            }
            let path = dir.join(name);
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !m.is_symlink()) {
                continue;
            }
            if let Ok(file) = File::options().write(true).open(path) {
                let _ = file.set_modified(SystemTime::now());
            }
        }
        if self.bytes.is_some_and(|n| n <= limit) {
            return Ok(Vec::new());
        }
        let mut files = scan(dir)?;
        let mut total: u64 = files.iter().map(|f| f.bytes).sum();
        let mut removed = Vec::new();
        if total > limit {
            files.sort_unstable_by_key(|f| f.used);
            for file in files {
                if total <= limit * 4 / 5 {
                    break;
                }
                if active.contains(&file.name) || self.handing_off.contains_key(&file.name) {
                    continue;
                }
                if fs::remove_file(&file.path).is_ok() {
                    total = total.saturating_sub(file.bytes);
                    removed.push(file.name);
                }
            }
        }
        self.bytes = Some(total);
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, name: &str) {
        fs::write(dir.join(name), [42; 10]).unwrap();
    }

    #[test]
    fn clear_only_owned_inactive_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let original = format!("original-{}.png", "a".repeat(32));
        let legacy = format!("{}.jpg", "b".repeat(32));
        let kept = format!("original-{}.jpg", "c".repeat(32));
        for name in [
            &*original,
            &legacy,
            &kept,
            "ugoira-9.gif",
            "personal.jpg",
            ".image-temp",
        ] {
            put(dir, name);
        }
        fs::create_dir(dir.join("online_parts")).unwrap();
        put(&dir.join("online_parts"), "ugoira-9.gif");
        let mut cache = Cache::default();
        let active = HashSet::from([kept.clone()]);
        let stats = cache
            .inspect(dir, true, Some(Kind::Original), &active)
            .unwrap();
        assert_eq!(stats.total.bytes, 30);
        assert_eq!(stats.categories[&Kind::Legacy].files, 1);
        assert_eq!(cache.epoch(Kind::Animation), 0);
        assert_eq!(cache.epoch(Kind::Original), 1);
        assert!(!dir.join(original).exists());
        assert!(dir.join(&legacy).exists());
        assert_eq!(
            cache.inspect(dir, true, None, &active).unwrap().total.files,
            1
        );
        for name in [
            &*kept,
            "personal.jpg",
            ".image-temp",
            "online_parts/ugoira-9.gif",
        ] {
            assert!(dir.join(name).exists());
        }
        assert_eq!(Kind::parse("../ugoira-9.gif"), None);
        assert_eq!(Kind::parse("ugoira-0.gif"), None);
    }

    #[test]
    fn protect_handoff_until_first_access_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut cache = Cache::default();
        let name = "ugoira-2.gif";
        put(dir, name);
        cache.handoff(&dir.join(name));
        assert_eq!(
            cache
                .inspect(dir, true, None, &HashSet::new())
                .unwrap()
                .total
                .files,
            1
        );
        assert_eq!(
            cache
                .maintain(dir, 5, &HashSet::new(), vec![name.into()])
                .unwrap(),
            [name]
        );
    }

    #[test]
    fn recent_and_in_use_survive_pruning() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for n in 1..=4 {
            let name = format!("ugoira-{n}.gif");
            put(dir, &name);
            File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 * n))
                .unwrap();
        }
        let active = HashSet::from(["ugoira-1.gif".into()]);
        let mut cache = Cache::default();
        let removed = cache
            .maintain(dir, 30, &active, vec!["ugoira-2.gif".into()])
            .unwrap();
        assert_eq!(removed, ["ugoira-3.gif", "ugoira-4.gif"]);
        assert_eq!(cache.bytes, Some(20));
        cache.published(10, 17);
        assert_eq!(cache.bytes, Some(27));
        assert_eq!(
            Kind::from_url("https://i.pximg.net/img-original/a.jpg"),
            Kind::Original
        );
        assert_eq!(
            Kind::from_url("https://i.pximg.net/c/250x250/img-master/b.jpg"),
            Kind::Thumbnail
        );
        assert_eq!(
            Kind::from_url("https://i.pximg.net/user-profile/c.png"),
            Kind::Avatar
        );
        assert_eq!(
            Kind::from_url("https://i.pximg.net/img-master/d.jpg"),
            Kind::Preview
        );
    }

    #[test]
    #[ignore = "隔离缓存目录扫描基准"]
    fn bench_cache_scans() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for n in 1..=1000 {
            put(dir, &format!("ugoira-{n}.gif"));
        }
        let start = std::time::Instant::now();
        for _ in 0..10 {
            assert_eq!(scan(dir).unwrap().len(), 1000);
        }
        let before = start.elapsed();
        let start = std::time::Instant::now();
        let mut cache = Cache::default();
        for _ in 0..10 {
            cache
                .maintain(dir, 1_000_000, &HashSet::new(), vec![])
                .unwrap();
        }
        assert_eq!(cache.bytes, Some(10000));
        eprintln!(
            "1000 files, 10 capacity checks, always scan {before:?}, calibrated {:?}",
            start.elapsed()
        );
    }
}
