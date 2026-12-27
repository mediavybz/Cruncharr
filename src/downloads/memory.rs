//! A ceiling for users who keep the temp folder in RAM.
//!
//! Everything written there is memory. Episodes that waited behind a slow encode once took so much
//! of it that the server stopped a virtual machine. A download therefore starts only if the memory
//! of the app, its encoders and its temp files leaves room for one more episode, for the rest of
//! those that are running, and for an encoder that has yet to start. A temp folder on a disk is
//! not limited.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::config::Download;

const GIB: u64 = 1 << 30;
/// Of the available memory, unless the user sets a limit.
const AUTOMATIC_SHARE: f64 = 0.25;

/// The state of the ceiling, for finding out why a download waits.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStatus {
    applies: bool,
    limit_bytes: u64,
    used_bytes: u64,
    episode_estimate_bytes: u64,
    encoder_estimate_bytes: u64,
}

pub struct MemoryBudget {
    is_in_ram: Box<dyn Fn(&Path) -> bool + Send + Sync>,
    in_use: Box<dyn Fn(&Path) -> u64 + Send + Sync>,
    available: u64,
    /// The largest sizes seen so far. A longer episode or a slower preset raises them.
    episode: AtomicU64,
    encoder: AtomicU64,
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::new(is_in_ram, memory_in_use, available_memory())
    }
}

impl MemoryBudget {
    pub fn new(
        is_in_ram: impl Fn(&Path) -> bool + Send + Sync + 'static,
        in_use: impl Fn(&Path) -> u64 + Send + Sync + 'static,
        available: u64,
    ) -> Self {
        Self {
            is_in_ram: Box::new(is_in_ram),
            in_use: Box::new(in_use),
            available,
            episode: (3 * GIB).into(),
            encoder: (4 * GIB).into(),
        }
    }

    /// Notes the size of an episode's temp files at their largest.
    pub fn saw_episode(&self, bytes: u64) {
        self.episode.fetch_max(bytes, Ordering::Relaxed);
    }

    /// Notes the memory of an encoder at its largest.
    pub fn saw_encoder(&self, bytes: u64) {
        self.encoder.fetch_max(bytes, Ordering::Relaxed);
    }

    fn applies(&self, settings: &Download) -> bool {
        settings.use_temp_folder && (self.is_in_ram)(Path::new(&settings.temp_dir))
    }

    fn limit(&self, settings: &Download) -> u64 {
        if settings.temp_memory_limit_gb > 0.0 {
            (settings.temp_memory_limit_gb * GIB as f64) as u64
        } else {
            (self.available as f64 * AUTOMATIC_SHARE) as u64
        }
    }

    pub fn status(&self, settings: &Download) -> MemoryStatus {
        let applies = self.applies(settings);
        let used = || (self.in_use)(Path::new(&settings.temp_dir));
        MemoryStatus {
            applies,
            limit_bytes: self.limit(settings),
            used_bytes: if applies { used() } else { 0 },
            episode_estimate_bytes: self.episode.load(Ordering::Relaxed),
            encoder_estimate_bytes: self.encoder.load(Ordering::Relaxed),
        }
    }

    /// Whether one more episode and so many encoders fit. If not, says what is missing.
    ///
    /// `running` are the episodes that may still grow, with their folder if they have one yet.
    pub fn has_room(
        &self,
        settings: &Download,
        running: &[Option<PathBuf>],
        encoders: usize,
    ) -> Result<(), String> {
        if !self.applies(settings) {
            return Ok(());
        }
        let episode = self.episode.load(Ordering::Relaxed);
        let growth = running.iter().map(|folder| {
            let written = folder.as_deref().map_or(0, size_of_folder);
            episode.saturating_sub(written)
        });
        let used = (self.in_use)(Path::new(&settings.temp_dir)) + growth.sum::<u64>();
        let limit = self.limit(settings);
        let needed = episode + encoders as u64 * self.encoder.load(Ordering::Relaxed);
        if used + needed <= limit {
            return Ok(());
        }
        let gb = |bytes: u64| bytes as f64 / GIB as f64;
        // The memory in use alone would look as if the queue were stuck.
        Err(format!(
            "Waiting for RAM: next episode needs {:.1} GB; {:.1} of {:.1} GB in use or \
             kept for running downloads",
            gb(needed),
            gb(used),
            gb(limit)
        ))
    }
}

/// The memory of the app and its encoders, and of the files they wrote to RAM. File cache is left
/// out, because the system frees it when needed.
fn memory_in_use(temp_folder: &Path) -> u64 {
    let of_container = [
        ("/sys/fs/cgroup/memory.stat", "anon", "shmem"),
        (
            "/sys/fs/cgroup/memory/memory.stat",
            "total_rss",
            "total_shmem",
        ),
    ]
    .into_iter()
    .find_map(|(path, processes, files)| {
        read_memory_stat(&std::fs::read_to_string(path).ok()?, processes, files)
    });
    of_container.unwrap_or_else(|| own_memory() + size_of_folder(temp_folder))
}

fn read_memory_stat(stat: &str, processes: &str, files: &str) -> Option<u64> {
    let value = |name: &str| {
        let mut lines = stat.lines().filter_map(|line| line.split_once(' '));
        lines.find(|(key, _)| *key == name)?.1.parse::<u64>().ok()
    };
    Some(value(processes)? + value(files).unwrap_or(0))
}

/// The memory a process uses now.
pub fn memory_of_process(id: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
    read_kilobytes(&status, "VmRSS:")
}

fn own_memory() -> u64 {
    memory_of_process(std::process::id()).unwrap_or(0)
}

fn read_kilobytes(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find_map(|line| line.strip_prefix(name))?;
    let kilobytes: u64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kilobytes * 1024)
}

/// The limit of the container, or the memory of the computer.
fn available_memory() -> u64 {
    let of_computer = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| read_kilobytes(&info, "MemTotal:"));
    let limits = [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ];
    // Without a limit, the first file says "max" and the second an absurdly large number.
    let of_container = limits
        .into_iter()
        .find_map(|path| std::fs::read_to_string(path).ok()?.trim().parse().ok());
    of_computer
        .unwrap_or(8 * GIB)
        .min(of_container.unwrap_or(u64::MAX))
}

pub fn size_of_folder(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    let sizes = entries.flatten().map(|entry| match entry.metadata() {
        Ok(info) if info.is_dir() => size_of_folder(&entry.path()),
        Ok(info) => info.len(),
        Err(_) => 0,
    });
    sizes.sum()
}

fn is_in_ram(folder: &Path) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_owned());
    is_on_ram_disk(&mounts, &folder.to_string_lossy())
}

/// Looks up the mount a path is on. The one with the longest name that contains it is the one.
fn is_on_ram_disk(mounts: &str, path: &str) -> bool {
    let mounts = mounts.lines().filter_map(|line| {
        // "id parent major:minor root mount-point options ... - type source options"
        let (place, kind) = line.split_once(" - ")?;
        let point = place.split(' ').nth(4)?.replace("\\040", " ");
        Some((point, kind.split(' ').next()?))
    });
    let contains = |point: &str| match path.strip_prefix(point.trim_end_matches('/')) {
        Some(rest) => rest.is_empty() || rest.starts_with('/'),
        None => false,
    };
    mounts
        .filter(|(point, _)| contains(point))
        .max_by_key(|(point, _)| point.len())
        .is_some_and(|(_, kind)| matches!(kind, "tmpfs" | "ramfs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(used: u64, is_in_ram: bool) -> MemoryBudget {
        MemoryBudget::new(move |_| is_in_ram, move |_| used, 64 * GIB)
    }

    fn settings(use_temp_folder: bool, limit: f64) -> Download {
        Download {
            use_temp_folder,
            temp_memory_limit_gb: limit,
            ..Download::default()
        }
    }

    #[test]
    fn only_a_folder_on_a_ram_disk_counts_as_memory() {
        let mounts = "\
472 300 0:80 / / rw,relatime master:1 - overlay overlay rw,lowerdir=/x
553 472 0:34 /Cruncharr /tmp/cruncharr rw,relatime - tmpfs tmpfs rw,inode64
560 472 0:51 /appdata/Cruncharr /config rw,relatime - zfs cache/appdata rw
561 472 0:52 /data/media/Anime /downloads rw,relatime - fuse.shfs shfs rw";
        for (path, expected) in [
            ("/tmp/cruncharr", true),
            ("/tmp/cruncharr/.crtmp-1", true),
            ("/tmp/cruncharr-other", false),
            ("/downloads/temp", false),
            ("/config", false),
        ] {
            assert_eq!(is_on_ram_disk(mounts, path), expected, "{path}");
        }
    }

    #[test]
    fn file_cache_is_not_memory_in_use() {
        let stat = "anon 654249984\nfile 95416320\nshmem 51576832\n";
        let used = read_memory_stat(stat, "anon", "shmem");
        assert_eq!(used, Some(654_249_984 + 51_576_832));
        assert_eq!(read_memory_stat("file 1", "anon", "shmem"), None);
        assert_eq!(
            read_kilobytes("MemTotal:   2 kB\n", "MemTotal:"),
            Some(2048)
        );
    }

    #[test]
    fn the_limit_is_a_quarter_of_the_memory_unless_set() {
        assert_eq!(budget(0, true).limit(&settings(true, 0.0)), 16 * GIB);
        assert_eq!(budget(0, true).limit(&settings(true, 6.0)), 6 * GIB);
    }

    #[test]
    fn a_download_waits_until_the_episode_and_a_new_encoder_fit() {
        let settings = settings(true, 10.0);
        // 3 GB for the episode and 4 GB for the encoder.
        assert_eq!(budget(3 * GIB, true).has_room(&settings, &[], 1), Ok(()));
        assert_eq!(
            budget(4 * GIB, true)
                .has_room(&settings, &[], 1)
                .unwrap_err(),
            "Waiting for RAM: next episode needs 7.0 GB; 4.0 of 10.0 GB in use or kept for \
             running downloads"
        );
        // A running encoder is part of the memory in use.
        assert_eq!(budget(4 * GIB, true).has_room(&settings, &[], 0), Ok(()));
    }

    #[test]
    fn what_running_downloads_have_yet_to_write_is_kept_for_them() {
        let settings = settings(true, 10.0);
        let folder = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(folder.path().join("video.mp4")).unwrap();
        file.set_len(2 * GIB).unwrap();
        let has_room = |running: &[Option<&Path>]| {
            let running: Vec<_> = running.iter().map(|it| it.map(Path::to_owned)).collect();
            budget(2 * GIB, true)
                .has_room(&settings, &running, 0)
                .is_ok()
        };
        // 2 GB are written, 1 GB is to come, and the next one needs 3 GB.
        assert!(has_room(&[Some(folder.path())]));
        assert!(has_room(&[Some(folder.path()), None]));
        assert!(!has_room(&[Some(folder.path()), None, None]));
    }

    #[test]
    fn a_temp_folder_on_a_disk_is_not_limited() {
        let on_disk = budget(60 * GIB, false);
        assert_eq!(on_disk.has_room(&settings(true, 1.0), &[], 1), Ok(()));
        let unused = budget(60 * GIB, true);
        assert_eq!(unused.has_room(&settings(false, 1.0), &[], 1), Ok(()));
    }

    #[test]
    fn estimates_only_grow() {
        let budget = budget(0, true);
        budget.saw_episode(GIB);
        budget.saw_encoder(9 * GIB);
        let status = budget.status(&settings(true, 0.0));
        assert_eq!(status.episode_estimate_bytes, 3 * GIB);
        assert_eq!(status.encoder_estimate_bytes, 9 * GIB);
    }
}
