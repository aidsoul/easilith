use super::compare::CompareMode;
use super::state::ViewerMips;
use super::{VIEWER_PROXY_MAX_PIXELS, WM_APP_WORKER_READY};
use crate::screenshots::io::{self, AnimatedImageData, PixelSurface, ViewerLoadedImage};
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub(super) struct PreloadedProxy {
    pub(super) path: PathBuf,
    pub(super) loaded: ViewerLoadedImage,
    pub(super) mips: ViewerMips,
    pub(super) file_bytes: u64,
    pub(super) max_dim: u32,
}

pub(super) struct PrimaryJob {
    pub(super) gen: u64,
    pub(super) target_index: usize,
    pub(super) delta: isize,
    pub(super) path: PathBuf,
    pub(super) max_dim: u32,
}

pub(super) struct CompareJob {
    pub(super) gen: u64,
    pub(super) path: PathBuf,
    pub(super) mode: CompareMode,
    pub(super) max_dim: u32,
    pub(super) inherit_rotation: bool,
}

pub(super) struct FullResJob {
    pub(super) gen: u64,
    pub(super) for_compare: bool,
    pub(super) path: PathBuf,
    pub(super) rotation_quarters: u8,
    pub(super) proxy_max_dim: u32,
}

pub(super) struct AnimJob {
    pub(super) gen: u64,
    pub(super) path: PathBuf,
    pub(super) rotation_quarters: u8,
}

pub(super) struct PrefetchJob {
    pub(super) gen: u64,
    pub(super) path: PathBuf,
    pub(super) max_dim: u32,
}

pub(super) enum WorkerResult {
    PrimaryLoaded {
        gen: u64,
        target_index: usize,
        preloaded: PreloadedProxy,
    },
    PrimaryFailed {
        gen: u64,
        target_index: usize,
        delta: isize,
    },
    CompareLoaded {
        gen: u64,
        preloaded: PreloadedProxy,
        mode: CompareMode,
        inherit_rotation: bool,
    },
    CompareFailed {
        gen: u64,
    },
    PrefetchLoaded {
        gen: u64,
        preloaded: PreloadedProxy,
    },
    FullResLoaded {
        gen: u64,
        for_compare: bool,
        path: PathBuf,
        rotation_quarters: u8,
        surface: Option<PixelSurface>,
        full_mips: ViewerMips,
    },
    AnimLoaded {
        gen: u64,
        path: PathBuf,
        rotation_quarters: u8,
        anim: Option<AnimatedImageData>,
    },
}

#[derive(Default)]
struct WorkerSlots {
    shutdown: bool,
    primary: Option<PrimaryJob>,
    compare: Option<CompareJob>,
    full_res_a: Option<FullResJob>,
    full_res_b: Option<FullResJob>,
    anim: Option<AnimJob>,
    prefetch: Vec<PrefetchJob>,
}

struct WorkerShared {
    hwnd_raw: isize,
    nav_gen: AtomicU64,
    full_gen: AtomicU64,
    full_b_gen: AtomicU64,
    compare_gen: AtomicU64,
    slots: Mutex<WorkerSlots>,
    cvar: Condvar,
    results: Mutex<Vec<WorkerResult>>,
}

impl WorkerShared {
    fn notify_ui(&self) {
        if self.hwnd_raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(self.hwnd_raw as *mut c_void),
                    WM_APP_WORKER_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn push_result(&self, res: WorkerResult) {
        let mut guard = self
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.push(res);
        drop(guard);
        self.notify_ui();
    }
}

/// Ephemeral single background thread for the Image Viewer window.
/// Blocks on a `Condvar` (`0.0%` idle CPU) and joins cleanly when the viewer closes.
pub(super) struct ViewerWorker {
    shared: Arc<WorkerShared>,
    handle: Option<JoinHandle<()>>,
}

impl ViewerWorker {
    pub(super) fn spawn(hwnd: HWND) -> Self {
        let shared = Arc::new(WorkerShared {
            hwnd_raw: hwnd.0 as isize,
            nav_gen: AtomicU64::new(1),
            full_gen: AtomicU64::new(1),
            full_b_gen: AtomicU64::new(1),
            compare_gen: AtomicU64::new(1),
            slots: Mutex::new(WorkerSlots::default()),
            cvar: Condvar::new(),
            results: Mutex::new(Vec::new()),
        });
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("easilith-viewer-worker".to_string())
            .spawn(move || worker_loop(worker_shared))
            .ok();
        Self { shared, handle }
    }

    pub(super) fn current_nav_gen(&self) -> u64 {
        self.shared.nav_gen.load(Ordering::Acquire)
    }

    pub(super) fn current_full_gen(&self) -> u64 {
        self.shared.full_gen.load(Ordering::Acquire)
    }

    pub(super) fn current_full_b_gen(&self) -> u64 {
        self.shared.full_b_gen.load(Ordering::Acquire)
    }

    pub(super) fn current_compare_gen(&self) -> u64 {
        self.shared.compare_gen.load(Ordering::Acquire)
    }

    /// Advances `nav_gen`, `full_gen`, and `full_b_gen`, discarding queued stale jobs.
    pub(super) fn bump_nav_gen(&self) -> u64 {
        let next = self.shared.nav_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.shared.full_gen.fetch_add(1, Ordering::AcqRel);
        let _ = self.shared.full_b_gen.fetch_add(1, Ordering::AcqRel);
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.primary = None;
        slots.full_res_a = None;
        slots.full_res_b = None;
        slots.anim = None;
        slots.prefetch.clear();
        next
    }

    pub(super) fn bump_full_gen(&self) -> u64 {
        let next = self.shared.full_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.shared.full_b_gen.fetch_add(1, Ordering::AcqRel);
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.full_res_a = None;
        slots.full_res_b = None;
        next
    }

    /// Cancels any pending Compare B proxy load and its full-res load without affecting Image A.
    pub(super) fn bump_compare_gen(&self) -> u64 {
        let next = self.shared.compare_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.shared.full_b_gen.fetch_add(1, Ordering::AcqRel);
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.compare = None;
        slots.full_res_b = None;
        next
    }

    pub(super) fn request_primary(&self, job: PrimaryJob) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.primary = Some(job);
        slots.prefetch.clear();
        self.shared.cvar.notify_one();
    }

    pub(super) fn request_compare(&self, job: CompareJob) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.compare = Some(job);
        slots.full_res_b = None;
        self.shared.cvar.notify_one();
    }

    pub(super) fn request_prefetch(&self, jobs: Vec<PrefetchJob>) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.prefetch = jobs;
        self.shared.cvar.notify_one();
    }

    pub(super) fn request_full_res(&self, job: FullResJob) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if job.for_compare {
            slots.full_res_b = Some(job);
        } else {
            slots.full_res_a = Some(job);
        }
        self.shared.cvar.notify_one();
    }

    pub(super) fn request_anim(&self, job: AnimJob) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slots.anim = Some(job);
        self.shared.cvar.notify_one();
    }

    pub(super) fn drain_results(&self) -> Vec<WorkerResult> {
        let mut guard = self
            .shared
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    }
}

impl Drop for ViewerWorker {
    fn drop(&mut self) {
        let _ = self.shared.nav_gen.fetch_add(1, Ordering::AcqRel);
        let _ = self.shared.full_gen.fetch_add(1, Ordering::AcqRel);
        let _ = self.shared.full_b_gen.fetch_add(1, Ordering::AcqRel);
        let _ = self.shared.compare_gen.fetch_add(1, Ordering::AcqRel);
        {
            let mut slots = self
                .shared
                .slots
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slots.shutdown = true;
            slots.primary = None;
            slots.compare = None;
            slots.full_res_a = None;
            slots.full_res_b = None;
            slots.anim = None;
            slots.prefetch.clear();
        }
        self.shared.cvar.notify_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

enum NextJob {
    Primary(PrimaryJob),
    Compare(CompareJob),
    FullRes(FullResJob),
    Anim(AnimJob),
    Prefetch(PrefetchJob),
}

fn decode_proxy_bundle(path: PathBuf, max_dim: u32) -> Option<PreloadedProxy> {
    let loaded = io::load_viewer_image_proxy(&path, max_dim, VIEWER_PROXY_MAX_PIXELS)?;
    let mips = ViewerMips::build(&loaded.surface);
    let file_bytes = fs::symlink_metadata(&path)
        .ok()
        .map(|m| m.len())
        .unwrap_or(0);
    Some(PreloadedProxy {
        path,
        loaded,
        mips,
        file_bytes,
        max_dim,
    })
}

fn worker_loop(shared: Arc<WorkerShared>) {
    loop {
        let job = {
            let mut slots = shared
                .slots
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if slots.shutdown {
                    return;
                }
                if let Some(p) = slots.primary.take() {
                    break NextJob::Primary(p);
                }
                if let Some(c) = slots.compare.take() {
                    break NextJob::Compare(c);
                }
                if let Some(f) = slots.full_res_a.take() {
                    break NextJob::FullRes(f);
                }
                if let Some(f) = slots.full_res_b.take() {
                    break NextJob::FullRes(f);
                }
                if let Some(a) = slots.anim.take() {
                    break NextJob::Anim(a);
                }
                if !slots.prefetch.is_empty() {
                    let pf = slots.prefetch.remove(0);
                    break NextJob::Prefetch(pf);
                }
                slots = shared
                    .cvar
                    .wait(slots)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };

        match job {
            NextJob::Primary(job) => {
                if job.gen != shared.nav_gen.load(Ordering::Acquire) {
                    continue;
                }
                match decode_proxy_bundle(job.path, job.max_dim) {
                    Some(preloaded) => {
                        if job.gen == shared.nav_gen.load(Ordering::Acquire) {
                            shared.push_result(WorkerResult::PrimaryLoaded {
                                gen: job.gen,
                                target_index: job.target_index,
                                preloaded,
                            });
                        }
                    }
                    None => {
                        if job.gen == shared.nav_gen.load(Ordering::Acquire) {
                            shared.push_result(WorkerResult::PrimaryFailed {
                                gen: job.gen,
                                target_index: job.target_index,
                                delta: job.delta,
                            });
                        }
                    }
                }
            }
            NextJob::Compare(job) => {
                if job.gen != shared.compare_gen.load(Ordering::Acquire) {
                    continue;
                }
                match decode_proxy_bundle(job.path, job.max_dim) {
                    Some(preloaded) => {
                        if job.gen == shared.compare_gen.load(Ordering::Acquire) {
                            shared.push_result(WorkerResult::CompareLoaded {
                                gen: job.gen,
                                preloaded,
                                mode: job.mode,
                                inherit_rotation: job.inherit_rotation,
                            });
                        }
                    }
                    None => {
                        if job.gen == shared.compare_gen.load(Ordering::Acquire) {
                            shared.push_result(WorkerResult::CompareFailed { gen: job.gen });
                        }
                    }
                }
            }
            NextJob::FullRes(job) => {
                let gen_atom = if job.for_compare {
                    &shared.full_b_gen
                } else {
                    &shared.full_gen
                };
                if job.gen != gen_atom.load(Ordering::Acquire) {
                    continue;
                }
                let surface = io::load_viewer_image_full(&job.path)
                    .and_then(|s| s.rotate_quarters(job.rotation_quarters))
                    .filter(PixelSurface::is_valid);
                if job.gen != gen_atom.load(Ordering::Acquire) {
                    continue;
                }
                let full_mips = surface
                    .as_ref()
                    .map(|s| ViewerMips::build_for_full_res(s, job.proxy_max_dim))
                    .unwrap_or_else(|| ViewerMips { levels: Vec::new() });
                if job.gen == gen_atom.load(Ordering::Acquire) {
                    shared.push_result(WorkerResult::FullResLoaded {
                        gen: job.gen,
                        for_compare: job.for_compare,
                        path: job.path,
                        rotation_quarters: job.rotation_quarters,
                        surface,
                        full_mips,
                    });
                }
            }
            NextJob::Anim(job) => {
                if job.gen != shared.nav_gen.load(Ordering::Acquire) {
                    continue;
                }
                let mut anim = io::load_animated_image(&job.path);
                if job.gen != shared.nav_gen.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(ref mut a) = anim {
                    let q = job.rotation_quarters & 3;
                    if q != 0 {
                        for frame in &mut a.frames {
                            match q {
                                1 => {
                                    if let Some(rot) = frame.surface.rotate_90(true) {
                                        frame.surface = rot;
                                    }
                                }
                                2 => {
                                    frame.surface.rotate_180_in_place();
                                }
                                3 => {
                                    if let Some(rot) = frame.surface.rotate_90(false) {
                                        frame.surface = rot;
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let Some(first) = a.frames.first() {
                            a.width = first.surface.width;
                            a.height = first.surface.height;
                        }
                    }
                }
                if job.gen == shared.nav_gen.load(Ordering::Acquire) {
                    shared.push_result(WorkerResult::AnimLoaded {
                        gen: job.gen,
                        path: job.path,
                        rotation_quarters: job.rotation_quarters,
                        anim,
                    });
                }
            }
            NextJob::Prefetch(job) => {
                if job.gen != shared.nav_gen.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(preloaded) = decode_proxy_bundle(job.path, job.max_dim) {
                    if job.gen == shared.nav_gen.load(Ordering::Acquire) {
                        shared.push_result(WorkerResult::PrefetchLoaded {
                            gen: job.gen,
                            preloaded,
                        });
                    }
                }
            }
        }
    }
}
