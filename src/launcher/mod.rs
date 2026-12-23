pub mod bookmarks;
pub mod calc;
pub mod commands;
pub mod crawler;
pub mod db;
pub mod icons;
pub mod index;
pub mod overlay;
pub mod path_browser;
pub mod watcher;
pub mod windows_search;

use crate::clipboard_history::ClipboardHistoryStore;
use crate::config::{AppConfig, LauncherAlias};
use crawler::LauncherIgnoreFilter;
use db::LauncherDbWorker;
use index::RamIndex;
use overlay::LauncherOverlay;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, RwLock,
};
use watcher::LauncherWatcher;

/// Top-level runtime controller for the Spotlight-style Quick Search (`Win+F`) module.
/// Stored as `Option<LauncherController>` inside `ModuleRegistry` for strict dynamic load/unload.
pub struct LauncherController {
    ram_index: Arc<RwLock<RamIndex>>,
    indexing_flag: Arc<AtomicBool>,
    aliases: Arc<RwLock<Vec<LauncherAlias>>>,
    clipboard_store: Arc<RwLock<Option<Arc<ClipboardHistoryStore>>>>,
    // Drop order matters: close overlay UI first, stop filesystem watcher second,
    // then flush & close the SQLite WAL writer thread cleanly.
    overlay: Option<LauncherOverlay>,
    watcher: Option<LauncherWatcher>,
    db_worker: Option<Arc<LauncherDbWorker>>,
}

impl LauncherController {
    pub fn start(
        cfg: &AppConfig,
        initial_clipboard_store: Option<Arc<ClipboardHistoryStore>>,
    ) -> Option<Self> {
        let ram_index = Arc::new(RwLock::new(RamIndex::new()));
        let indexing_flag = Arc::new(AtomicBool::new(false));
        let aliases = Arc::new(RwLock::new(cfg.launcher_aliases.clone()));
        let clipboard_store = Arc::new(RwLock::new(initial_clipboard_store));

        let db_worker = Arc::new(LauncherDbWorker::start(Arc::clone(&ram_index))?);

        let overlay = LauncherOverlay::start(
            Arc::clone(&ram_index),
            Arc::clone(&db_worker),
            Arc::clone(&indexing_flag),
            Arc::clone(&aliases),
            Arc::clone(&clipboard_store),
            cfg.launcher_max_results,
            cfg.launcher_index_recent,
        )?;

        let ignore_filter = LauncherIgnoreFilter::from_config(
            &cfg.launcher_excluded_folders,
            &cfg.launcher_excluded_patterns,
            cfg.launcher_respect_gitignore,
        );

        let watcher = LauncherWatcher::start(
            Arc::clone(&ram_index),
            Arc::clone(&db_worker),
            cfg.launcher_folders.clone(),
            ignore_filter,
            cfg.launcher_index_recent,
            Arc::clone(&indexing_flag),
        )?;

        Some(Self {
            ram_index,
            indexing_flag,
            aliases,
            clipboard_store,
            overlay: Some(overlay),
            watcher: Some(watcher),
            db_worker: Some(db_worker),
        })
    }

    pub fn set_clipboard_store(&self, store: Option<Arc<ClipboardHistoryStore>>) {
        if let Ok(mut guard) = self.clipboard_store.write() {
            *guard = store;
        }
    }

    pub fn toggle_overlay(&self) {
        if let Some(ref ov) = self.overlay {
            ov.toggle();
        }
    }

    pub fn update_config(&self, cfg: &AppConfig) {
        if let Ok(mut guard) = self.aliases.write() {
            *guard = cfg.launcher_aliases.clone();
        }
        if let Some(ref ov) = self.overlay {
            ov.update_config(cfg.launcher_max_results, cfg.launcher_index_recent);
        }
        if let Some(ref w) = self.watcher {
            let ignore_filter = LauncherIgnoreFilter::from_config(
                &cfg.launcher_excluded_folders,
                &cfg.launcher_excluded_patterns,
                cfg.launcher_respect_gitignore,
            );
            w.update_config(
                cfg.launcher_folders.clone(),
                ignore_filter,
                cfg.launcher_index_recent,
            );
        }
    }

    pub fn rebuild_index(&self) {
        if let Some(ref w) = self.watcher {
            w.request_rebuild();
        }
    }

    pub fn is_indexing(&self) -> bool {
        self.indexing_flag.load(Ordering::Relaxed)
            || self
                .watcher
                .as_ref()
                .map(|w| w.is_indexing())
                .unwrap_or(false)
    }

    pub fn indexed_count(&self) -> usize {
        self.ram_index
            .read()
            .map(|guard| guard.len())
            .unwrap_or(0)
    }

    pub fn estimated_ram_bytes(&self) -> u64 {
        self.ram_index
            .read()
            .map(|guard| guard.estimated_heap_bytes())
            .unwrap_or(0)
    }
}

impl Drop for LauncherController {
    fn drop(&mut self) {
        // 1. Destroy overlay window & join UI thread first (releases its Arc<LauncherDbWorker>).
        self.overlay.take();
        // 2. Cancel overlapped ReadDirectoryChangesW handles & join watcher thread.
        self.watcher.take();
        // 3. Flush pending batched writes & close SQLite WAL worker cleanly.
        self.db_worker.take();
        // 4. Release RAM index buffers before trimming process working set.
        if let Ok(mut guard) = self.ram_index.write() {
            *guard = RamIndex::new();
        }
    }
}
