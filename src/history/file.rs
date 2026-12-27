//! A list that is kept in memory and in a compressed file with daily backups.

use std::fs;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use chrono::{Local, NaiveDate, Utc};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::files;

const BACKUPS: usize = 5;

pub struct ListFile<T> {
    path: PathBuf,
    /// Missing until the file has been read. As long as that fails, nothing is written either, so
    /// a list that only looks empty never replaces the user's.
    list: Mutex<Option<Loaded<T>>>,
}

struct Loaded<T> {
    items: Vec<T>,
    /// Stands for the content that was read or saved last. A list of several megabytes is not
    /// written again if nothing changed.
    saved: u64,
    version: Option<Version>,
}

/// Tells whether the file changed. The command line writes to it while the server runs.
type Version = (SystemTime, u64);

fn version(path: &Path) -> Option<Version> {
    let info = fs::metadata(path).ok()?;
    Some((info.modified().ok()?, info.len()))
}

fn fingerprint(content: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(content);
    hasher.finish()
}

impl<T: Clone + Serialize + DeserializeOwned> ListFile<T> {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            list: Mutex::default(),
        }
    }

    pub fn read<R>(&self, work: impl FnOnce(&[T]) -> R) -> Result<R, String> {
        let list = self.loaded()?;
        Ok(work(list.as_ref().map_or(&[], |list| &list.items)))
    }

    /// Changes the list. If it cannot be saved, the change is kept and saved with the next one.
    pub fn change<R>(&self, work: impl FnOnce(&mut Vec<T>) -> R) -> Result<R, String> {
        let mut list = self.loaded()?;
        let list = list.as_mut().expect("the list has been loaded");
        let result = work(&mut list.items);
        if let Err(error) = self.save(list) {
            tracing::error!("{error}");
        }
        Ok(result)
    }

    /// Changes the list only if the change can also be saved.
    pub fn change_saved<R>(
        &self,
        work: impl FnOnce(&mut Vec<T>) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut list = self.loaded()?;
        let list = list.as_mut().expect("the list has been loaded");
        let before = list.items.clone();
        let result = work(&mut list.items).and_then(|result| self.save(list).map(|()| result));
        if result.is_err() {
            list.items = before;
        }
        result
    }

    fn loaded(&self) -> Result<MutexGuard<'_, Option<Loaded<T>>>, String> {
        let mut list = self.list.lock().unwrap();
        let version = version(&self.path);
        // A file that is gone, maybe with its whole disk, does not empty the list.
        let is_current = |list: &Loaded<T>| version.is_none() || version == list.version;
        if !list.as_ref().is_some_and(is_current) {
            let items = load(&self.path)?;
            let content = serde_json::to_vec(&items).map_err(|error| error.to_string())?;
            let saved = fingerprint(&content);
            *list = Some(Loaded {
                items,
                saved,
                version,
            });
        }
        Ok(list)
    }

    fn save(&self, list: &mut Loaded<T>) -> Result<(), String> {
        let content = serde_json::to_vec(&list.items).map_err(|error| error.to_string())?;
        let fingerprint = fingerprint(&content);
        if fingerprint == list.saved {
            return Ok(());
        }
        let write = || {
            let mut packed = GzEncoder::new(Vec::new(), Compression::default());
            packed.write_all(&content)?;
            let packed = packed.finish()?;
            if self.path.exists() {
                fs::copy(
                    &self.path,
                    backup_path(&self.path, Local::now().date_naive()),
                )?;
            }
            files::write(&self.path, &packed)
        };
        write().map_err(|error| format!("Could not save {}: {error}", self.path.display()))?;
        list.saved = fingerprint;
        list.version = version(&self.path);
        for (_, outdated) in backups(&self.path).into_iter().skip(BACKUPS) {
            let _ = fs::remove_file(outdated);
        }
        Ok(())
    }
}

/// Reads the list. A damaged file is replaced by its newest readable backup and kept beside it.
fn load<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, String> {
    let error = match unpack(path) {
        Ok(items) => return Ok(items),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => error,
    };
    let name = path.display();
    if !is_damage(&error) {
        return Err(format!(
            "Could not read {name}: {error}. Nothing is changed until the file can be read."
        ));
    }
    let restored = backups(path)
        .into_iter()
        .find_map(|(_, backup)| Some((unpack(&backup).ok()?, backup)));
    let Some((items, backup)) = restored else {
        return Err(format!(
            "{name} is damaged: {error}. Nothing is changed until the file is repaired or restored \
             from a backup."
        ));
    };
    let mut damaged = path.as_os_str().to_owned();
    damaged.push(format!(".corrupt-{}", Utc::now().format("%Y%m%d-%H%M%S")));
    let damaged = PathBuf::from(damaged);
    fs::rename(path, &damaged)
        .and_then(|()| fs::copy(&backup, path))
        .map_err(|error| {
            format!(
                "Could not restore {name} from {}: {error}",
                backup.display()
            )
        })?;
    tracing::error!(
        "{name} was damaged ({error}) and has been restored from {}. The damaged file was kept as {}.",
        backup.display(),
        damaged.display()
    );
    Ok(items)
}

/// Whether the content is the problem, and not the access to the file.
fn is_damage(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof
    )
}

fn unpack<T: DeserializeOwned>(path: &Path) -> io::Result<Vec<T>> {
    let content = fs::read(path)?;
    let mut unpacked = Vec::new();
    let text = if content.starts_with(&[0x1f, 0x8b]) {
        GzDecoder::new(&*content).read_to_end(&mut unpacked)?;
        &unpacked
    } else {
        content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&content)
    };
    serde_json::from_slice(text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn backup_path(path: &Path, date: NaiveDate) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{date}.bak"))
}

/// The backups of a file, newest first.
fn backups(path: &Path) -> Vec<(NaiveDate, PathBuf)> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let date = |backup: &str| -> Option<NaiveDate> {
        let date = backup.strip_prefix(&format!(".{name}."))?;
        date.strip_suffix(".bak")?.parse().ok()
    };
    let folder = path.parent().and_then(|folder| fs::read_dir(folder).ok());
    let mut found: Vec<_> = folder
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((date(entry.file_name().to_str()?)?, entry.path())))
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(folder: &Path) -> ListFile<i32> {
        ListFile::new(folder.join("list.json"))
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_change_is_saved_and_the_earlier_file_becomes_the_backup_of_the_day() {
        let folder = tempfile::tempdir().unwrap();
        let list = numbers(folder.path());
        list.change(|items| items.push(1)).unwrap();
        list.change(|items| items.push(2)).unwrap();
        assert_eq!(numbers(folder.path()).read(<[i32]>::to_vec), Ok(vec![1, 2]));
        let backup = backup_path(&list.path, Local::now().date_naive());
        assert_eq!(unpack::<i32>(&backup).unwrap(), [1]);

        fs::remove_file(&backup).unwrap();
        list.change(|items| items.sort()).unwrap();
        assert!(!backup.exists(), "nothing changed, so nothing is written");
    }

    #[test]
    fn what_another_process_saved_is_not_overwritten() {
        let folder = tempfile::tempdir().unwrap();
        let (server, command_line) = (numbers(folder.path()), numbers(folder.path()));
        server.change(|items| items.push(1)).unwrap();
        command_line.change(|items| items.push(2)).unwrap();
        server.change(|items| items.push(3)).unwrap();
        assert_eq!(command_line.read(<[i32]>::to_vec), Ok(vec![1, 2, 3]));

        fs::remove_file(&server.path).unwrap();
        assert_eq!(server.read(<[i32]>::to_vec), Ok(vec![1, 2, 3]));
    }

    #[test]
    fn only_the_newest_backups_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        let list = numbers(folder.path());
        for day in 1..=7 {
            fs::write(
                folder.path().join(format!(".list.json.2026-01-0{day}.bak")),
                "[]",
            )
            .unwrap();
        }
        fs::write(folder.path().join(".other.json.2026-01-01.bak"), "[]").unwrap();
        list.change(|items| items.push(1)).unwrap();
        let kept = names(folder.path());
        let kept: Vec<_> = kept.iter().map(String::as_str).collect();
        assert_eq!(
            kept,
            [
                ".list.json.2026-01-03.bak",
                ".list.json.2026-01-04.bak",
                ".list.json.2026-01-05.bak",
                ".list.json.2026-01-06.bak",
                ".list.json.2026-01-07.bak",
                ".other.json.2026-01-01.bak",
                "list.json"
            ]
        );
    }

    #[test]
    fn a_damaged_file_is_restored_from_the_newest_readable_backup() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        fs::write(path.join("list.json"), [0x1f, 0x8b, 8, 0]).unwrap();
        fs::write(path.join(".list.json.2026-01-01.bak"), "[1]").unwrap();
        fs::write(path.join(".list.json.2026-01-02.bak"), "[1,2]").unwrap();
        fs::write(path.join(".list.json.2026-01-03.bak"), "[1,2").unwrap();
        assert_eq!(numbers(path).read(<[i32]>::to_vec), Ok(vec![1, 2]));
        assert_eq!(fs::read(path.join("list.json")).unwrap(), b"[1,2]");
        assert!(names(path)
            .iter()
            .any(|name| name.starts_with("list.json.corrupt-")));
    }

    #[test]
    fn a_damaged_file_without_a_backup_is_never_overwritten() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("list.json");
        fs::write(&path, "{broken").unwrap();
        let list = numbers(folder.path());
        assert!(list.change(|items| items.push(1)).is_err());
        assert!(list.read(<[i32]>::len).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{broken");
        // Once the file is repaired, the app works again without a restart.
        fs::write(&path, "[7]").unwrap();
        assert_eq!(list.read(<[i32]>::to_vec), Ok(vec![7]));
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_kept_or_undone() {
        let folder = tempfile::tempdir().unwrap();
        let list = numbers(folder.path());
        list.change(|items| items.push(1)).unwrap();
        let blocked = folder.path().join("list.json.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(list
            .change_saved(|items| {
                items.push(2);
                Ok(())
            })
            .is_err());
        assert_eq!(list.read(<[i32]>::to_vec), Ok(vec![1]));
        list.change(|items| items.push(3)).unwrap();
        fs::remove_dir(&blocked).unwrap();
        list.change(|_| ()).unwrap();
        assert_eq!(numbers(folder.path()).read(<[i32]>::to_vec), Ok(vec![1, 3]));
    }
}
