//! A list in a readable JSON file. A file that cannot be read is an error and is left alone:
//! starting with an empty list would lose what still has to be done.

use std::marker::PhantomData;
use std::path::PathBuf;
use std::{fs, io};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::files;

pub struct StateFile<T> {
    path: PathBuf,
    items: PhantomData<fn(T) -> T>,
}

impl<T: Serialize + DeserializeOwned> StateFile<T> {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            items: PhantomData,
        }
    }

    pub fn read(&self) -> Result<Vec<T>, String> {
        let error = |error: String| format!("{} cannot be read: {error}", self.path.display());
        match fs::read(&self.path) {
            Ok(content) => serde_json::from_slice(&content).map_err(|e| error(e.to_string())),
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(failure) => Err(error(failure.to_string())),
        }
    }

    pub fn write(&self, items: &[T]) -> Result<(), String> {
        let content = serde_json::to_vec_pretty(items).map_err(|error| error.to_string())?;
        files::write(&self.path, &content)
            .map_err(|error| format!("{} cannot be saved: {error}", self.path.display()))
    }
}
