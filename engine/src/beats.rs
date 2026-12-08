//! Beat and downbeat detection for songs.
//!
//! The stored result is the model's raw output. Any tidying (filling quiet intros,
//! dropping erratic beats) happens where the beats are used (ui/js/beatfit.js), so it can
//! be tuned without detecting again. This is the only module that knows which library
//! does the detecting.
use crate::media;
use anyhow::{anyhow, Result};
use beat_this::{BeatThis, Model, RtenRuntime, Runtime, Tensor};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Identifies what produced a result, so cached or saved beats can be told apart after upgrades.
pub const ENGINE_ID: &str = "beat-this/small@1.1.0";
pub const MEL_MODEL: &str = "mel_spectrogram.onnx";
pub const BEAT_MODEL: &str = "beat_this_small.onnx";
const RATE: u32 = 22050;
/// The model's output frames per second.
const FPS: f64 = 50.0;
/// New frames the model covers with each 30 s chunk.
const STRIDE_FRAMES: usize = 1488;
/// Share of the progress bar taken by decoding the file.
const DECODE_SHARE: f64 = 0.15;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BeatInfo {
    /// Schema version.
    pub v: u32,
    pub engine: String,
    /// Median tempo, for display (0 if no beat was found).
    pub bpm: f64,
    /// 10th and 90th percentile of the tempo over 8-beat stretches.
    pub bpm_min: f64,
    pub bpm_max: f64,
    /// Seconds from the start of the file.
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    /// Model confidence (0..1) for each entry of `beats` / `downbeats`.
    pub beat_conf: Vec<f64>,
    pub downbeat_conf: Vec<f64>,
    /// Decoded length of the song (s).
    pub length: f64,
    /// When it was detected (ms since 1970).
    pub at: u64,
}

/// Called with 0..1 as work gets done; returning false cancels.
pub type Progress = Box<dyn FnMut(f64) -> bool + Send>;

struct Job {
    progress: Progress,
    done: usize,
    chunks: usize,
}

/// Wraps a model so each chunk it processes can report progress and be cancelled.
struct Watched<M> {
    inner: M,
    job: Option<Arc<Mutex<Option<Job>>>>,
}

impl<M: Model> Model for Watched<M> {
    fn run(&mut self, inputs: &[(&str, &Tensor)]) -> Result<HashMap<String, Tensor>> {
        let out = self.inner.run(inputs)?;
        if let Some(job) = &self.job {
            if let Some(j) = job.lock().unwrap().as_mut() {
                j.done += 1;
                let f = (j.done as f64 / j.chunks as f64).min(1.0);
                if !(j.progress)(DECODE_SHARE + (1.0 - DECODE_SHARE) * f) {
                    return Err(anyhow!("cancelled"));
                }
            }
        }
        Ok(out)
    }
}

pub struct Detector {
    bt: BeatThis<Watched<<RtenRuntime as Runtime>::Model>>,
    job: Arc<Mutex<Option<Job>>>,
}

impl Detector {
    /// Loads the two model files from `models_dir`.
    pub fn load(models_dir: &Path) -> Result<Self> {
        let job = Arc::new(Mutex::new(None));
        let mel = RtenRuntime.load_model(&models_dir.join(MEL_MODEL))?;
        let beat = RtenRuntime.load_model(&models_dir.join(BEAT_MODEL))?;
        let bt = BeatThis::from_models(
            Watched { inner: mel, job: None },
            Watched { inner: beat, job: Some(job.clone()) },
        );
        Ok(Self { bt, job })
    }

    /// Detects the beats of a whole audio file.
    pub fn detect(&mut self, path: &Path, mut progress: Progress) -> Result<BeatInfo> {
        if !progress(0.0) {
            return Err(anyhow!("cancelled"));
        }
        let pcm = media::decode_audio_mono(path, RATE)?;
        let length = pcm.len() as f64 / RATE as f64;
        if !progress(DECODE_SHARE) {
            return Err(anyhow!("cancelled"));
        }
        let chunks = ((length * FPS) as usize).div_ceil(STRIDE_FRAMES).max(1);
        *self.job.lock().unwrap() = Some(Job { progress, done: 0, chunks });
        let result = self.bt.analyze_owned(pcm, RATE);
        *self.job.lock().unwrap() = None;
        let a = result?;
        Ok(summarize(&a.beats, &a.downbeats, &a.beat_logits, &a.downbeat_logits, length))
    }
}

fn round(x: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (x * k).round() / k
}

/// Probability at the highest-scoring frame next to time `t`.
fn confidence(logits: &[f32], t: f64) -> f64 {
    let f = (t * FPS).round() as usize;
    let lo = f.saturating_sub(2);
    let hi = (f + 3).min(logits.len());
    let best = logits.get(lo..hi).and_then(|w| w.iter().copied().reduce(f32::max));
    best.map_or(0.0, |l| round(1.0 / (1.0 + (-l as f64).exp()), 2))
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = p * (sorted.len() - 1) as f64;
    let (a, b) = (i.floor() as usize, i.ceil() as usize);
    sorted[a] + (sorted[b] - sorted[a]) * (i - a as f64)
}

/// (median, low, high) tempo in BPM from beat times.
fn tempo(beats: &[f64]) -> (f64, f64, f64) {
    let mut gaps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).filter(|&g| g > 0.1 && g < 3.0).collect();
    if gaps.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    gaps.sort_by(f64::total_cmp);
    // over 8 beats, not single gaps: those are only measured to 20 ms
    let mut local: Vec<f64> = beats.windows(9).map(|w| 60.0 * 8.0 / (w[8] - w[0])).collect();
    if local.is_empty() {
        let bpm = 60.0 / percentile(&gaps, 0.5);
        return (bpm, bpm, bpm);
    }
    local.sort_by(f64::total_cmp);
    (percentile(&local, 0.5), percentile(&local, 0.1), percentile(&local, 0.9))
}

fn summarize(beats: &[f32], downbeats: &[f32], beat_logits: &[f32], downbeat_logits: &[f32], length: f64) -> BeatInfo {
    let beats: Vec<f64> = beats.iter().map(|&b| round(b as f64, 3)).collect();
    let downbeats: Vec<f64> = downbeats.iter().map(|&b| round(b as f64, 3)).collect();
    let (bpm, lo, hi) = tempo(&beats);
    BeatInfo {
        v: 1,
        engine: ENGINE_ID.into(),
        bpm: round(bpm, 1),
        bpm_min: round(lo, 1),
        bpm_max: round(hi, 1),
        beat_conf: beats.iter().map(|&t| confidence(beat_logits, t)).collect(),
        downbeat_conf: downbeats.iter().map(|&t| confidence(downbeat_logits, t)).collect(),
        beats,
        downbeats,
        length: round(length, 3),
        at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_of_a_steady_grid() {
        let beats: Vec<f64> = (0..40).map(|i| i as f64 * 0.5).collect();
        assert_eq!(tempo(&beats), (120.0, 120.0, 120.0));
        assert_eq!(tempo(&[1.0]), (0.0, 0.0, 0.0));
    }

    #[test]
    fn confidence_is_the_best_nearby_frame() {
        let mut logits = vec![-10.0f32; 100];
        logits[51] = 0.0;
        assert_eq!(confidence(&logits, 1.0), 0.5);
        assert_eq!(confidence(&logits, 50.0), 0.0);
    }
}
