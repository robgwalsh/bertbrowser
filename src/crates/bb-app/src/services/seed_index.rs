//! What an MFT pass leaves behind, made from an ordinary walk: a harness run is unelevated, so nothing
//! else ever gives it folder sizes, a disk-usage map or a whole-PC search with answers. Reached only through
//! `App::harness_seed_index`, which the product's seams refuse.

use std::collections::HashMap;
use std::sync::Arc;

use bb_core::FileTime;
use bb_core::cancel::CancelToken;
use bb_core::data::{DirSizeResult, FsIndexRepository};
use bb_core::fs::{FileSystemWalker, IndexCrawler};
use bb_paths::PathKey;

use crate::app::Inner;
use crate::ids::{AppError, AppResult};

fn invalid(e: impl std::fmt::Display) -> AppError {
    AppError::Invalid(e.to_string())
}

impl Inner {
    /// Indexes everything under `root` and stores every folder's total. Answers the root's key.
    pub(crate) fn seed_index(&self, root: &str) -> AppResult<String> {
        crate::tools::disk::require_dir(root)?;
        let none = CancelToken::none();
        let root_key = PathKey::canonicalize(root).map_err(invalid)?;
        IndexCrawler::new(Arc::new(FsIndexRepository::new(self.db.clone())))
            .crawl(root, &none, None)
            .map_err(invalid)?;

        let empty = |key: &str| DirSizeResult {
            path_key: key.to_string(),
            size_bytes: 0,
            file_count: 0,
            dir_count: 0,
            incomplete: false,
            computed_utc: FileTime::now(),
        };
        let mut totals = HashMap::from([(root_key.clone(), empty(&root_key))]);
        FileSystemWalker::walk(root, true, false, &none, |entry| {
            if entry.is_directory {
                totals
                    .entry(entry.path_key.clone())
                    .or_insert_with(|| empty(&entry.path_key));
            }
            // Onto every folder above it, up to and including the root.
            let mut key = entry.path_key.as_str();
            while key != root_key {
                let Some(cut) = key.rfind('\\') else { break };
                key = &key[..cut];
                // A drive root keeps its separator.
                if key.len() < root_key.len() {
                    key = &root_key;
                }
                let above = totals.entry(key.to_string()).or_insert_with(|| empty(key));
                above.size_bytes += entry.size_bytes;
                if entry.is_directory {
                    above.dir_count += 1;
                } else {
                    above.file_count += 1;
                }
            }
            true
        })
        .map_err(|_| AppError::Invalid(format!("could not read {root}")))?;
        self.dir_sizes
            .upsert_many(totals.values())
            .map_err(invalid)?;
        Ok(root_key)
    }
}
