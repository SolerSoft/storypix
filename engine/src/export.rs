//! Full video export: renders every frame and pipes it to ffmpeg (H.264 MP4).

use crate::audio;
use crate::encode::{self, HwEncoder};
use crate::media::{self, ffmpeg};
use crate::model::{Project, Slide};
use crate::render::{self, ImgAsset, SlideAssets};
use crate::timeline::{self, FrameSpec, Timeline};
use crate::yuv;
use anyhow::{anyhow, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;
use tiny_skia::Pixmap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportRequest {
    pub project: Project,
    /// slide id -> PNG path with the rasterised text layer
    pub overlays: HashMap<String, String>,
    pub out_path: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// x264 CRF (lower = better)
    pub crf: u32,
    pub preset: String,
    /// The user has agreed to use files on network shares (\\\\server\\share).
    pub allow_network: bool,
    /// "x264" (processor only, best quality per MB), or "hardware" / "auto" (the Mac's video
    /// hardware or an NVIDIA, AMD or Intel graphics chip when it works, much faster; otherwise
    /// the processor).
    pub encoder: String,
}
impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            project: Project::default(),
            overlays: HashMap::new(),
            out_path: String::new(),
            width: 1920,
            height: 1080,
            fps: 30,
            crf: 19,
            preset: "medium".into(),
            allow_network: false,
            encoder: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: String,
    pub frac: f64,
    pub frame: u64,
    pub frames: u64,
    pub eta: f64,
}

/// Frames of one clip, decoded by ffmpeg and read on their own thread so a few are
/// always waiting.
struct VideoReader {
    decoder: Arc<Mutex<Decoder>>,
    frames: Option<mpsc::Receiver<Pixmap>>,
    thread: Option<JoinHandle<()>>,
    idx: i64,
    last: Option<Arc<Pixmap>>,
}

/// The ffmpeg now decoding a clip, shared so that dropping the reader can stop it.
#[derive(Default)]
struct Decoder {
    child: Option<Child>,
    stopped: bool,
}

/// What to decode from a clip, and at what size.
struct ClipSource {
    path: PathBuf,
    start: f64,
    dur: f64,
    w: u32,
    h: u32,
    fps: u32,
    /// Piped as yuv420p (see `is_420`) rather than RGBA.
    yuv: bool,
    /// The export may use the graphics hardware.
    hardware: bool,
}

/// Frames read ahead per clip (about 33 MB each at 4K).
const CLIP_QUEUE: usize = 2;

/// Graphics-chip video decoders to try, in order, before the processor.
const HW_DECODERS: &[&str] = if cfg!(target_os = "windows") {
    &["cuda", "d3d11va"]
} else if cfg!(target_os = "macos") {
    &["videotoolbox"]
} else {
    &["cuda", "vaapi"]
};

impl ClipSource {
    fn command(&self, hwaccel: Option<&str>) -> Command {
        let (convert, pix_fmt) = if self.yuv {
            (":out_color_matrix=bt709:out_range=tv:flags=bicubic+accurate_rnd,setsar=1,format=yuv420p", "yuv420p")
        } else {
            (":flags=bicubic,setsar=1", "rgba")
        };
        let mut c = ffmpeg();
        if let Some(hw) = hwaccel {
            c.args(["-hwaccel", hw]);
        }
        if self.start > 0.0 {
            c.args(["-ss", &format!("{:.3}", self.start)]);
        }
        c.args(["-protocol_whitelist", "file,pipe,fd", "-i"]).arg(&self.path);
        c.args(["-t", &format!("{:.3}", self.dur.max(0.05))]);
        let filter = format!("fps={},scale={}:{}{convert}", self.fps, self.w, self.h);
        c.args(["-an", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", pix_fmt, "-"]);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        c
    }
}

impl VideoReader {
    fn new(src: ClipSource, grade: Option<[f32; 12]>) -> Self {
        let decoder = Arc::new(Mutex::new(Decoder::default()));
        let shared = decoder.clone();
        let (tx, rx) = mpsc::sync_channel(CLIP_QUEUE);
        let thread = std::thread::spawn(move || read_clip(&src, grade, &shared, &tx));
        Self { decoder, frames: Some(rx), thread: Some(thread), idx: -1, last: None }
    }

    /// The clip's frame number `target`, or its last frame once the clip has ended.
    fn advance_to(&mut self, target: i64) -> Option<Arc<Pixmap>> {
        while self.idx < target {
            let Some(Ok(frame)) = self.frames.as_ref().map(|f| f.recv()) else {
                self.frames = None;
                break;
            };
            self.last = Some(Arc::new(frame));
            self.idx += 1;
        }
        self.last.clone()
    }
}

/// True for plain 4:2:0 video, which loses nothing by being piped as yuv420p. Clips with
/// transparency, RGB or finer colour detail keep the RGBA path.
fn is_420(path: &Path) -> bool {
    media::command(&media::tools().ffprobe)
        .args(["-v", "error", "-protocol_whitelist", "file,pipe,fd", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=pix_fmt", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| {
            let fmt = String::from_utf8_lossy(&o.stdout);
            matches!(fmt.lines().next(), Some("yuv420p" | "yuvj420p" | "yuv420p10le" | "yuv420p12le" | "nv12" | "p010le"))
        })
}

/// Runs until the clip ends or the reader is dropped. A graphics chip that cannot decode
/// the clip, or gives up part way, hands over to the next decoder from the same frame.
fn read_clip(src: &ClipSource, grade: Option<[f32; 12]>, decoder: &Mutex<Decoder>, frames: &SyncSender<Pixmap>) {
    // Clips on the RGBA path are unusual formats: leave those to the processor.
    let hardware = if src.hardware && src.yuv { HW_DECODERS } else { &[] };
    let mut sent = 0;
    for hwaccel in hardware.iter().map(|h| Some(*h)).chain([None]) {
        let out = {
            let mut d = decoder.lock().unwrap();
            if d.stopped {
                return;
            }
            let Ok(mut child) = src.command(hwaccel).spawn() else { return };
            let out = child.stdout.take().unwrap();
            d.child = Some(child);
            out
        };
        if !pass_frames(out, src, grade, &mut sent, frames) {
            return;
        }
        let child = decoder.lock().unwrap().child.take();
        let finished = child.is_some_and(|mut c| c.wait().is_ok_and(|s| s.success()));
        if finished && sent > 0 {
            return;
        }
    }
}

/// Convert and queue one ffmpeg's frames, skipping the `sent` already queued by an earlier
/// one. False once nobody wants any more.
fn pass_frames(mut out: ChildStdout, src: &ClipSource, grade: Option<[f32; 12]>, sent: &mut u64, frames: &SyncSender<Pixmap>) -> bool {
    let Some(size) = tiny_skia::IntSize::from_wh(src.w, src.h) else { return false };
    let (w, h) = (src.w as usize, src.h as usize);
    let mut raw = vec![0u8; if src.yuv { yuv::frame_len(w, h) } else { w * h * 4 }];
    let mut n = 0;
    while out.read_exact(&mut raw).is_ok() {
        n += 1;
        if n <= *sent {
            continue;
        }
        let rgba = if src.yuv {
            let mut rgba = vec![0u8; w * h * 4];
            yuv::to_rgba(&raw, w, h, &mut rgba);
            rgba
        } else {
            let mut rgba = raw.clone();
            for px in rgba.chunks_exact_mut(4) {
                px[3] = 255;
            }
            rgba
        };
        let Some(mut frame) = Pixmap::from_vec(rgba, size) else { return false };
        if let Some(m) = &grade {
            render::apply_grade(&mut frame, m);
        }
        if frames.send(frame).is_err() {
            return false;
        }
        *sent += 1;
    }
    true
}

impl Drop for VideoReader {
    fn drop(&mut self) {
        // Stop ffmpeg and close the queue first, so the thread cannot be left waiting.
        {
            let mut d = self.decoder.lock().unwrap();
            d.stopped = true;
            if let Some(c) = &mut d.child {
                let _ = c.kill();
            }
        }
        self.frames = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(mut c) = self.decoder.lock().unwrap().child.take() {
            let _ = c.wait();
        }
    }
}

/// Start reading the clip in tile `ti` of slide `si` (None for photos and unusable clips).
fn open_clip(project: &Project, si: usize, ti: usize, w: u32, h: u32, fps: u32, hardware: bool) -> Option<VideoReader> {
    let slide = &project.slides[si];
    let tile = &slide.tiles[ti];
    let m = project.media(tile.media_id.as_deref()?)?;
    if m.kind != "video" {
        return None;
    }
    let (vw, vh) = video_size(slide, ti, project, w, h)?;
    let clip_end = tile.trim_end.unwrap_or(m.duration).min(m.duration);
    let len = (clip_end - tile.trim_start).max(0.05).min(slide.duration + 0.5);
    let grade = tile.grade.as_ref().and_then(crate::model::grade_matrix);
    // Ordinary video comes through the pipe as YUV, which is much smaller than RGBA.
    let path = PathBuf::from(&m.path);
    let yuv = is_420(&path);
    Some(VideoReader::new(ClipSource { path, start: tile.trim_start, dur: len, w: vw, h: vh, fps, yuv, hardware }, grade))
}

fn even(x: f64) -> u32 {
    let v = x.round().max(2.0) as u32;
    v + (v & 1)
}

/// Size a video tile's frames are decoded at.
fn video_size(slide: &Slide, ti: usize, project: &Project, w: u32, h: u32) -> Option<(u32, u32)> {
    let tile = &slide.tiles[ti];
    let m = project.media(tile.media_id.as_deref()?)?;
    let extra = if tile.motion == "custom" { timeline::max_zoom(tile) / tile.zoom.max(1.0) } else { 1.0 };
    let (dw, dh) = render::media_draw_size(tile, m.width as f64, m.height as f64, w as f64, h as f64, extra);
    // cap extreme zooms to keep memory sane
    let cap = 4096.0;
    let s = (cap / dw.max(dh)).min(1.0);
    Some((even(dw * s), even(dh * s)))
}

fn video_frame_for_blur(path: &Path, at: f64) -> Option<image::DynamicImage> {
    let out = ffmpeg()
        .args(["-ss", &format!("{:.3}", at.max(0.0))])
        .args(["-protocol_whitelist", "file,pipe,fd", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale='trunc(iw*sar/2)*2':ih,setsar=1,scale=400:-2", "-f", "image2pipe", "-vcodec", "png", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    image::load_from_memory(&out.stdout).ok()
}

pub fn load_slide_assets(project: &Project, slide: &Slide, overlay: Option<&String>, w: u32, h: u32) -> SlideAssets {
    let images: Vec<Option<Arc<ImgAsset>>> = slide
        .tiles
        .par_iter()
        .map(|tile| {
            let m = project.media(tile.media_id.as_deref()?)?;
            if m.kind != "image" {
                return None;
            }
            let extra = timeline::max_zoom(tile) / tile.zoom.max(1.0);
            let (dw, dh) = render::media_draw_size(tile, m.width as f64, m.height as f64, w as f64, h as f64, extra);
            let img = media::load_image_scaled(Path::new(&m.path), dw.ceil() as u32 + 2, dh.ceil() as u32 + 2).ok()?;
            let mut pix = render::pixmap_from_rgba(img.to_rgba8())?;
            if let Some(gm) = tile.grade.as_ref().and_then(crate::model::grade_matrix) {
                render::apply_grade(&mut pix, &gm);
            }
            Some(Arc::new(ImgAsset { pix }))
        })
        .collect();
    let blur_src = if slide.background.kind == "blur" {
        slide.tiles.iter().find_map(|t| {
            let m = project.media(t.media_id.as_deref()?)?;
            if m.kind == "image" {
                media::load_image_scaled(Path::new(&m.path), 400, 400).ok()
            } else if m.kind == "video" {
                video_frame_for_blur(Path::new(&m.path), t.trim_start + 0.5)
            } else {
                None
            }
        })
    } else {
        None
    };
    let background = Arc::new(render::make_background(&slide.background, blur_src.as_ref(), w, h));
    let overlay = overlay
        .filter(|p| p.to_lowercase().ends_with(".png") && media::is_local_media_path(p))
        .and_then(|p| Pixmap::load_png(p).ok())
        .map(Arc::new);
    SlideAssets { background, images, overlay }
}

pub fn export(req: &ExportRequest, cancel: &AtomicBool, progress: impl Fn(Progress) + Sync) -> Result<()> {
    if !req.out_path.to_lowercase().ends_with(".mp4") || !media::is_local_media_path(&req.out_path) {
        return Err(anyhow!("The video must be saved as a .mp4 file on this computer or a network drive."));
    }
    // Only ever read local files that exist; anything else is treated as missing.
    let mut cleaned = req.project.clone();
    for m in &mut cleaned.media {
        let declined_share = media::is_network(&m.path) && !req.allow_network;
        if declined_share || !media::is_local_media_path(&m.path) || !Path::new(&m.path).is_file() {
            m.path.clear();
        }
    }
    let project = &cleaned;
    let (w, h, fps) = (req.width.clamp(16, 7680) & !1, req.height.clamp(16, 4320) & !1, req.fps.clamp(10, 60));
    let tl = timeline::compute(project);
    if project.slides.is_empty() || tl.total <= 0.0 {
        return Err(anyhow!("The show has no slides."));
    }
    let frames = (tl.total * fps as f64).ceil() as u64;
    let tmp = std::env::temp_dir().join(format!("storypix_export_{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let wav = tmp.join("mix.wav");

    // ---- audio
    progress(Progress { phase: "Mixing audio".into(), frac: 0.0, frame: 0, frames, eta: 0.0 });
    let mixed = audio::mix(project, &tl, cancel, |f| {
        progress(Progress { phase: "Mixing audio".into(), frac: f * 0.03, frame: 0, frames, eta: 0.0 })
    })?;
    audio::write_wav(&wav, &mixed)?;
    drop(mixed);
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(anyhow!("Export cancelled"));
    }

    // ---- video
    let out_path = PathBuf::from(&req.out_path);
    let job = VideoJob { req, project, tl: &tl, wav: &wav, out_path: &out_path, w, h, fps, frames };
    let hw = encode::choose(&req.encoder, w, h, fps);
    let mut result = encode_video(&job, hw, cancel, &progress);
    // A graphics card can still refuse a real export (driver trouble, too many programs using
    // it). If that happens right at the start, do the export on the processor instead.
    if hw.is_some() && !cancel.load(Ordering::Relaxed) && matches!(&result, Err((_, written)) if *written <= 2 * fps as u64) {
        result = encode_video(&job, None, cancel, &progress);
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err((e, _)) = result {
        let _ = std::fs::remove_file(&out_path);
        return Err(e);
    }
    progress(Progress { phase: "Done".into(), frac: 1.0, frame: frames, frames, eta: 0.0 });
    Ok(())
}

struct VideoJob<'a> {
    req: &'a ExportRequest,
    project: &'a Project,
    tl: &'a Timeline,
    wav: &'a Path,
    out_path: &'a Path,
    w: u32,
    h: u32,
    fps: u32,
    frames: u64,
}

/// Render every frame into one ffmpeg run. On failure also returns how many frames the
/// encoder had accepted.
fn encode_video(job: &VideoJob, hw: Option<HwEncoder>, cancel: &AtomicBool, progress: &impl Fn(Progress)) -> Result<(), (anyhow::Error, u64)> {
    let &VideoJob { req, wav, out_path, w, h, fps, .. } = job;
    let mut enc = ffmpeg()
        .args(["-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-protocol_whitelist", "pipe,fd", "-i", "-"])
        .args(["-protocol_whitelist", "file,pipe,fd", "-i"])
        .arg(wav)
        .args(["-map", "0:v", "-map", "1:a"])
        .args(encode::codec_args(hw, req.crf, &req.preset, w, h, fps))
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", "-shortest"])
        .arg(out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start ffmpeg, the video engine that comes with StoryPix. Try reinstalling StoryPix.")
        .map_err(|e| (e, 0))?;
    let stdin = enc.stdin.take().unwrap();
    let mut stderr = enc.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    // Rendering and encoding overlap: finished frames queue up for a thread that feeds ffmpeg.
    // Chunk and queue are sized to keep 4K memory use modest (about 33 MB per frame).
    let chunk = rayon::current_num_threads().clamp(4, 12);
    let written = AtomicU64::new(0);
    let result: Result<()> = std::thread::scope(|scope| {
        let (frame_tx, frame_rx) = mpsc::sync_channel::<Pixmap>(chunk / 2);
        let written = &written;
        let writer = scope.spawn(move || write_frames(stdin, frame_rx, cancel, written));
        let rendered = render_frames(job, chunk as u64, frame_tx, written, cancel, progress);
        if rendered.is_err() {
            // also releases the writer if it is waiting on ffmpeg
            let _ = enc.kill();
        }
        let wrote = writer.join().unwrap_or_else(|_| Err(anyhow!("Encoder stopped")));
        rendered.and(wrote)
    });
    let done = written.load(Ordering::Relaxed);
    if result.is_err() {
        let _ = enc.kill();
    }
    let status = enc.wait().map_err(|e| (e.into(), done))?;
    let errtext = err_thread.join().unwrap_or_default();
    result.map_err(|e| (e, done))?;
    if !status.success() {
        return Err((anyhow!("ffmpeg failed: {}", errtext.lines().rev().take(5).collect::<Vec<_>>().join(" | ")), done));
    }
    Ok(())
}

/// Feed frames to ffmpeg in order; closing its input afterwards ends the video.
fn write_frames(mut stdin: ChildStdin, frames: mpsc::Receiver<Pixmap>, cancel: &AtomicBool, written: &AtomicU64) -> Result<()> {
    for frame in frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Export cancelled"));
        }
        stdin.write_all(frame.data()).map_err(|e| anyhow!("Encoder stopped: {e}"))?;
        written.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

/// Render all frames, `chunk` at a time, and send them on in order. Stops quietly if the
/// receiving end has gone (the writer reports why).
fn render_frames(
    job: &VideoJob,
    chunk: u64,
    out: SyncSender<Pixmap>,
    written: &AtomicU64,
    cancel: &AtomicBool,
    progress: &impl Fn(Progress),
) -> Result<()> {
    let &VideoJob { req, project, tl, w, h, fps, frames, .. } = job;
    std::thread::scope(|scope| {
        // Slide pictures are loaded ahead of time on their own thread, in show order.
        let (want_tx, want_rx) = mpsc::channel::<usize>();
        let (ready_tx, ready_rx) = mpsc::channel::<(usize, SlideAssets)>();
        scope.spawn(move || {
            for i in want_rx {
                let s = &project.slides[i];
                let loaded = load_slide_assets(project, s, req.overlays.get(&s.id), w, h);
                if ready_tx.send((i, loaded)).is_err() {
                    break;
                }
            }
        });
        let mut next_load = 0usize;
        let mut assets: HashMap<usize, Arc<SlideAssets>> = HashMap::new();
        let mut readers: HashMap<(usize, usize), VideoReader> = HashMap::new();
        let mut next_clips = 0usize;
        let started = Instant::now();
        let mut f0 = 0u64;
        while f0 < frames {
            if cancel.load(Ordering::Relaxed) {
                return Err(anyhow!("Export cancelled"));
            }
            let f1 = (f0 + chunk).min(frames);
            let specs: Vec<FrameSpec> = (f0..f1)
                .map(|f| timeline::frame_at(project, tl, f as f64 / fps as f64).unwrap())
                .collect();
            // slides needed in this chunk
            let mut needed: Vec<usize> = specs.iter().flat_map(|s| [Some(s.b), s.a.map(|a| a.0)]).flatten().collect();
            needed.sort();
            needed.dedup();
            let min_needed = needed[0];
            assets.retain(|k, _| *k >= min_needed);
            readers.retain(|k, _| k.0 >= min_needed);
            // ask for these slides and the two after them, then wait only for these
            let ahead = (needed[needed.len() - 1] + 2).min(project.slides.len() - 1);
            while next_load <= ahead {
                let _ = want_tx.send(next_load);
                next_load += 1;
            }
            while needed.iter().any(|i| !assets.contains_key(i)) {
                let (i, a) = ready_rx.recv().map_err(|_| anyhow!("Could not load the pictures for a slide."))?;
                assets.insert(i, Arc::new(a));
            }
            // start clips one slide early, so ffmpeg has opened and seeked before they show
            let clips_to = (needed[needed.len() - 1] + 1).min(project.slides.len() - 1);
            while next_clips <= clips_to {
                for ti in 0..project.slides[next_clips].tiles.len() {
                    if let Some(r) = open_clip(project, next_clips, ti, w, h, fps, job.req.encoder != "x264") {
                        readers.insert((next_clips, ti), r);
                    }
                }
                next_clips += 1;
            }
            // video frames, in order for each clip
            let mut vframes: Vec<HashMap<usize, Vec<Option<Arc<Pixmap>>>>> = Vec::with_capacity(specs.len());
            for spec in &specs {
                let mut map = HashMap::new();
                for (si, lt) in [Some((spec.b, spec.b_lt)), spec.a].into_iter().flatten() {
                    let slide = &project.slides[si];
                    let mut v = vec![None; slide.tiles.len()];
                    for (ti, frame) in v.iter_mut().enumerate() {
                        if let Some(r) = readers.get_mut(&(si, ti)) {
                            let target = (lt * fps as f64 + 1e-6).floor().max(0.0) as i64;
                            *frame = r.advance_to(target);
                        }
                    }
                    map.insert(si, v);
                }
                vframes.push(map);
            }
            // render in parallel
            let rendered: Vec<Pixmap> = specs
                .par_iter()
                .zip(vframes.par_iter())
                .map(|(spec, vf)| {
                    let render_one = |si: usize, lt: f64| {
                        let s = &project.slides[si];
                        let empty = vec![];
                        render::render_slide(project, s, &assets[&si], vf.get(&si).unwrap_or(&empty), lt, w, h)
                    };
                    let b = render_one(spec.b, spec.b_lt);
                    let mut frame = if spec.in_transition {
                        let a = spec.a.map(|(ai, alt)| render_one(ai, alt));
                        render::composite(a.as_ref(), &b, &project.slides[spec.b].transition.kind, spec.q)
                    } else {
                        b
                    };
                    render::apply_fade(&mut frame, spec.end_alpha);
                    frame
                })
                .collect();
            for frame in rendered {
                if out.send(frame).is_err() {
                    return Ok(());
                }
            }
            f0 = f1;
            let done = written.load(Ordering::Relaxed);
            let el = started.elapsed().as_secs_f64();
            let frac = done as f64 / frames as f64;
            let eta = if frac > 0.0 { el / frac * (1.0 - frac) } else { 0.0 };
            progress(Progress { phase: "Rendering video".into(), frac: 0.03 + 0.96 * frac, frame: done, frames, eta });
        }
        Ok(())
    })
}
