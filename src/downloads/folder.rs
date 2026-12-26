//! Keeps unfinished files apart, and puts finished ones where they belong.

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::Failed;

/// The unfinished files of one download. They are removed when it ends, in whatever way.
pub struct WorkFolder {
    path: PathBuf,
    is_kept: bool,
}

impl WorkFolder {
    /// `is_kept` leaves the files where they are, to find out what went wrong.
    pub fn create(place: &Path, is_kept: bool) -> io::Result<Self> {
        let path = place.join(format!(".crtmp-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path, is_kept })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(&mut self) {
        self.is_kept = true;
    }
}

impl Drop for WorkFolder {
    fn drop(&mut self) {
        if self.is_kept {
            return;
        }
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            tracing::warn!("{} could not be removed: {error}", self.path.display());
        }
    }
}

/// Moves a finished file to its place. A file that is there already is only replaced once the new
/// one is complete beside it.
pub async fn deliver(file: &Path, target: &Path, replaces: bool) -> Result<(), Failed> {
    let place = target.display();
    if !replaces && target.exists() {
        return Err(Failed::for_good(format!(
            "Output already exists at '{place}'."
        )));
    }
    let failed = |error: io::Error| {
        Failed::for_good(format!("The file could not be moved to '{place}': {error}"))
    };
    let folder = target.parent().unwrap_or(Path::new(""));
    tokio::fs::create_dir_all(folder).await.map_err(failed)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let id = Uuid::new_v4().simple();
    let beside = Unfinished(folder.join(format!(".{name}.crpart-{id}")));
    if tokio::fs::rename(file, &beside.0).await.is_err() {
        // The temp folder is often on another disk.
        tokio::fs::copy(file, &beside.0).await.map_err(failed)?;
        let _ = tokio::fs::remove_file(file).await;
    }
    tokio::fs::rename(&beside.0, target).await.map_err(failed)?;
    tracing::info!("Finished {place}");
    Ok(())
}

/// A copy that is removed if it does not become the finished file.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn files(existing: Option<&str>) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let (work, output) = (folder.path().join("work"), folder.path().join("output"));
        fs::create_dir(&work).unwrap();
        let (file, target) = (
            work.join("Episode.mkv"),
            output.join("Season 01/Episode.mkv"),
        );
        fs::write(&file, "new").unwrap();
        if let Some(existing) = existing {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, existing).unwrap();
        }
        (folder, file, target)
    }

    fn names_beside(target: &Path) -> Vec<String> {
        let entries = fs::read_dir(target.parent().unwrap()).unwrap().flatten();
        entries
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[tokio::test]
    async fn a_finished_file_takes_the_place_of_the_old_one() {
        let (_folder, file, target) = files(Some("old"));
        deliver(&file, &target, true).await.unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert!(!file.exists());
        assert_eq!(names_beside(&target), ["Episode.mkv"]);
    }

    #[tokio::test]
    async fn an_old_file_stays_unless_it_may_be_replaced() {
        let (_folder, file, target) = files(Some("old"));
        let failed = deliver(&file, &target, false).await.unwrap_err();
        assert!(!failed.may_work_later);
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    }

    #[tokio::test]
    async fn a_failed_move_leaves_nothing_behind() {
        let (_folder, file, target) = files(None);
        fs::create_dir_all(target.join("in the way")).unwrap();
        assert!(deliver(&file, &target, true).await.is_err());
        assert_eq!(names_beside(&target), ["Episode.mkv"]);
        assert!(target.is_dir());
    }

    #[test]
    fn unfinished_files_go_with_their_folder() {
        let place = tempfile::tempdir().unwrap();
        let path_of = |is_kept| {
            let folder = WorkFolder::create(place.path(), is_kept).unwrap();
            fs::write(folder.path().join("video.mp4"), "x").unwrap();
            folder.path().to_owned()
        };
        assert!(!path_of(false).exists());
        assert!(path_of(true).join("video.mp4").exists());
    }
}
