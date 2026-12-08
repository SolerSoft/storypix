//! Runs beat detection in the background, one song at a time.
//!
//! The page starts a numbered job and hears back with `beats-progress`, `beats-result`,
//! `beats-error` and finally `beats-done`, each carrying the job number. Results are also
//! kept in the cache folder, so a song used in another show isn't analysed again.
use serde::{Deserialize, Serialize};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use storypix_engine::beats::{BeatInfo, Detector, Progress, BEAT_MODEL, ENGINE_ID};
use storypix_engine::media;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Default)]
pub struct Beats {
    /// Loaded on first use.
    detector: Mutex<Option<Detector>>,
    /// Job numbers the page has cancelled. By number, because a cancel can arrive
    /// after the start of the job that follows it.
    cancelled: Mutex<HashSet<u32>>,
}

#[derive(Deserialize)]
pub struct Song {
    id: String,
    path: String,
}

#[derive(Serialize, Clone, Default)]
struct Event {
    job: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    beats: Option<BeatInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    msg: Option<String>,
}

/// Where the model files are: bundled with the app, beside a portable copy, or in the source tree.
fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let mut dirs: Vec<PathBuf> = app.path().resource_dir().ok().into_iter().collect();
    dirs.extend(std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)));
    if cfg!(debug_assertions) {
        dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    }
    dirs.into_iter()
        .map(|d| d.join("models"))
        .find(|d| d.join(BEAT_MODEL).is_file())
        .ok_or_else(|| "The beat detection files are missing. Reinstalling StoryPix should fix this.".into())
}

fn cached(file: &Path) -> Option<BeatInfo> {
    let info: BeatInfo = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    (info.engine == ENGINE_ID).then_some(info)
}

fn cache_file(cache: &Path, song: &Path) -> PathBuf {
    cache.join(format!("{}_beats.json", media::cache_key(song)))
}

/// The result of an earlier detection of this song, if there is one. Never analyses.
pub fn earlier(cache: &Path, song: &Path) -> Option<BeatInfo> {
    let file = cache_file(cache, song);
    let info = cached(&file)?;
    media::touch(&file);
    Some(info)
}

fn detect_one(app: &AppHandle, state: &Beats, cache: &Path, path: &str, force: bool, progress: Progress) -> Result<BeatInfo, String> {
    let path = Path::new(path);
    if !media::is_local_media_path(&path.to_string_lossy()) || !path.is_file() {
        return Err("The song file could not be found".into());
    }
    if !force {
        if let Some(info) = earlier(cache, path) {
            return Ok(info);
        }
    }
    let file = cache_file(cache, path);
    let mut slot = state.detector.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = Some(Detector::load(&models_dir(app)?).map_err(|e| e.to_string())?);
    }
    let detector = slot.as_mut().unwrap();
    let info = match catch_unwind(AssertUnwindSafe(|| detector.detect(path, progress))) {
        Ok(r) => r.map_err(|e| e.to_string())?,
        Err(_) => {
            *slot = None; // don't reuse a detector that crashed part-way
            return Err("Beat detection failed on this song".into());
        }
    };
    if let Ok(json) = serde_json::to_string(&info) {
        let _ = std::fs::create_dir_all(cache);
        let _ = std::fs::write(&file, json);
    }
    Ok(info)
}

/// Starts detecting the beats of `songs`. `force` ignores earlier results.
pub fn start(app: AppHandle, state: Arc<Beats>, cache: PathBuf, job: u32, songs: Vec<Song>, force: bool) {
    std::thread::spawn(move || {
        for song in songs {
            if state.is_cancelled(job) {
                break;
            }
            let event = Event { job, id: Some(song.id), ..Default::default() };
            let progress: Progress = {
                let (app, event, state) = (app.clone(), event.clone(), state.clone());
                Box::new(move |p| {
                    let _ = app.emit("beats-progress", Event { p: Some(p), ..event.clone() });
                    !state.is_cancelled(job)
                })
            };
            let result = detect_one(&app, &state, &cache, &song.path, force, progress);
            if state.is_cancelled(job) {
                break;
            }
            let _ = match result {
                Ok(info) => app.emit("beats-result", Event { beats: Some(info), ..event }),
                Err(msg) => app.emit("beats-error", Event { msg: Some(msg), ..event }),
            };
        }
        let _ = app.emit("beats-done", Event { job, ..Default::default() });
    });
}

impl Beats {
    pub fn cancel(&self, job: u32) {
        self.cancelled.lock().unwrap().insert(job);
    }

    fn is_cancelled(&self, job: u32) -> bool {
        self.cancelled.lock().unwrap().contains(&job)
    }
}
