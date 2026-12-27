//! Keeps unfinished files apart, and puts finished ones where they belong.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use uuid::Uuid;

use super::Failed;

const WORK_FOLDER: &str = ".crtmp-";
/// The name of a work folder that is kept for the user.
const KEPT_FOLDER: &str = ".crkept-";
/// Network folders are sometimes gone for a moment.
pub const PATIENCE: &[Duration] = &[
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

/// The unfinished files of one download. They are removed when it ends, in whatever way.
pub struct WorkFolder {
    path: PathBuf,
    is_kept: bool,
}

impl WorkFolder {
    /// `is_kept` leaves the files where they are, to find out what went wrong.
    pub fn create(place: &Path, is_kept: bool) -> io::Result<Self> {
        let path = place.join(format!("{WORK_FOLDER}{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path, is_kept })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Leaves the files where the user can get them, also after a restart. Returns the folder,
    /// which has a new name.
    pub fn keep(&mut self) -> &Path {
        self.is_kept = true;
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let kept = self
            .path
            .with_file_name(name.replace(WORK_FOLDER, KEPT_FOLDER));
        if std::fs::rename(&self.path, &kept).is_ok() {
            self.path = kept;
        }
        &self.path
    }
}

/// Removes what downloads left behind when the app was killed. Must not be called while any run.
pub fn remove_leftovers(place: &Path) {
    let Ok(entries) = std::fs::read_dir(place) else {
        return;
    };
    let names = entries.flatten().map(|entry| entry.file_name());
    for name in names.filter(|name| name.to_string_lossy().starts_with(WORK_FOLDER)) {
        let folder = place.join(name);
        match std::fs::remove_dir_all(&folder) {
            Ok(()) => tracing::info!("Removed the unfinished files in {}", folder.display()),
            Err(error) => tracing::warn!("{} could not be removed: {error}", folder.display()),
        }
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

/// Moves a finished file to its place, and tries again after each of the `waits`. If that does not
/// help, the file stays where it is.
pub async fn deliver(
    file: &Path,
    target: &Path,
    replaces: bool,
    waits: &[Duration],
) -> Result<(), Failed> {
    let place = target.display();
    if !replaces && target.exists() {
        return Err(Failed::for_good(format!(
            "Output already exists at '{place}'."
        )));
    }
    let mut waits = waits.iter();
    while let Err(error) = move_to(file, target).await {
        let reason = format!("The file could not be moved to '{place}': {error}");
        let Some(wait) = waits.next() else {
            return Err(Failed::for_good(reason));
        };
        tracing::warn!("{reason}. Next try in {} s", wait.as_secs());
        tokio::time::sleep(*wait).await;
    }
    tracing::info!("Finished {place}");
    Ok(())
}

/// A file that is there already is only replaced once the new one is complete beside it.
async fn move_to(file: &Path, target: &Path) -> io::Result<()> {
    let folder = target.parent().unwrap_or(Path::new(""));
    tokio::fs::create_dir_all(folder).await?;
    if tokio::fs::rename(file, target).await.is_ok() {
        return Ok(());
    }
    // The temp folder is often on another disk.
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let unfinished = format!(".{name}.crpart-");
    let mut others = tokio::fs::read_dir(folder).await?;
    while let Some(other) = others.next_entry().await? {
        // The app was killed while it copied this very file.
        if other.file_name().to_string_lossy().starts_with(&unfinished) {
            tokio::fs::remove_file(other.path()).await?;
        }
    }
    let id = Uuid::new_v4().simple();
    let beside = Unfinished(folder.join(format!("{unfinished}{id}")));
    tokio::fs::copy(file, &beside.0).await?;
    tokio::fs::rename(&beside.0, target).await?;
    if let Err(error) = tokio::fs::remove_file(file).await {
        tracing::warn!("{} could not be removed: {error}", file.display());
    }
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
        deliver(&file, &target, true, &[]).await.unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert!(!file.exists());
        assert_eq!(names_beside(&target), ["Episode.mkv"]);
    }

    #[tokio::test]
    async fn an_old_file_stays_unless_it_may_be_replaced() {
        let (_folder, file, target) = files(Some("old"));
        let failed = deliver(&file, &target, false, &[]).await.unwrap_err();
        assert!(!failed.may_work_later);
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    }

    #[tokio::test]
    async fn a_failed_move_leaves_nothing_behind() {
        let (_folder, file, target) = files(None);
        fs::create_dir_all(target.join("in the way")).unwrap();
        fs::write(target.with_file_name(".Episode.mkv.crpart-0"), "half").unwrap();
        assert!(deliver(&file, &target, true, &[]).await.is_err());
        assert_eq!(names_beside(&target), ["Episode.mkv"]);
        assert!(target.is_dir());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    }

    #[tokio::test]
    async fn a_file_waits_for_its_place() {
        let (_folder, file, target) = files(None);
        fs::create_dir_all(&target).unwrap();
        let freed = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            fs::remove_dir(&target).unwrap();
        };
        let waits = [Duration::from_millis(200)];
        let (delivered, ()) = tokio::join!(deliver(&file, &target, true, &waits), freed);
        delivered.unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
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

    #[test]
    fn only_forgotten_work_is_removed_at_the_start() {
        let place = tempfile::tempdir().unwrap();
        let folder = || WorkFolder::create(place.path(), true).unwrap();
        let (forgotten, mut kept) = (folder(), folder());
        fs::write(forgotten.path().join("video.mp4"), "x").unwrap();
        fs::write(kept.path().join("Episode.mkv"), "x").unwrap();
        fs::write(place.path().join("Other.mkv"), "x").unwrap();
        let kept = kept.keep().to_owned();
        remove_leftovers(place.path());
        assert!(!forgotten.path().exists());
        assert!(kept.join("Episode.mkv").exists());
        assert!(place.path().join("Other.mkv").exists());
    }
}
