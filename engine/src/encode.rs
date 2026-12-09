//! Picks the H.264 encoder for the finished video: the graphics hardware when it can
//! do the job, otherwise libx264 on the processor.

use crate::media::ffmpeg;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwEncoder {
    /// The Mac's video hardware.
    VideoToolbox,
    /// NVIDIA graphics cards (Windows and Linux).
    Nvenc,
    /// AMD graphics (Windows). Not yet tested on real hardware.
    Amf,
    /// Intel graphics, Quick Sync (Windows). Not yet tested on real hardware.
    Qsv,
}

impl HwEncoder {
    /// Short name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Self::VideoToolbox => "Mac",
            Self::Nvenc => "NVIDIA",
            Self::Amf => "AMD",
            Self::Qsv => "Intel",
        }
    }

    fn candidates() -> &'static [HwEncoder] {
        if cfg!(target_os = "macos") {
            &[Self::VideoToolbox]
        } else if cfg!(windows) {
            &[Self::Nvenc, Self::Amf, Self::Qsv]
        } else {
            &[Self::Nvenc]
        }
    }
}

/// The hardware encoder that works at this size, if any. Each size is checked once with a
/// tiny test encode using the real settings (some older cards cannot do H.264 at 4K).
pub fn hardware_encoder(w: u32, h: u32, fps: u32) -> Option<HwEncoder> {
    type Cache = HashMap<(u32, u32, u32), Option<HwEncoder>>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    *cache
        .entry((w, h, fps))
        .or_insert_with(|| HwEncoder::candidates().iter().copied().find(|&e| works(e, w, h, fps)))
}

fn works(enc: HwEncoder, w: u32, h: u32, fps: u32) -> bool {
    ffmpeg()
        .args(["-f", "lavfi", "-i", &format!("color=s={w}x{h}:r={fps}"), "-frames:v", "8"])
        .args(codec_args(Some(enc), 18, "medium", w, h, fps))
        .args(["-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The encoder an export should use for a request's `encoder` value:
/// "x264" is always the processor; "hardware" and "auto" use the hardware when it works.
pub fn choose(encoder: &str, w: u32, h: u32, fps: u32) -> Option<HwEncoder> {
    if encoder == "x264" {
        None
    } else {
        hardware_encoder(w, h, fps)
    }
}

/// ffmpeg output settings for the video stream (H.264 High, yuv420p, so it plays anywhere).
/// `crf` and `preset` are the x264 values of the quality tier; hardware settings follow from `crf`.
pub fn codec_args(hw: Option<HwEncoder>, crf: u32, preset: &str, w: u32, h: u32, fps: u32) -> Vec<String> {
    // Key frames every 2 s on the Mac (as before) and every 8 s elsewhere: a key frame stores
    // the whole picture again, which wastes space on photos that barely move.
    let gop = (fps * if hw == Some(HwEncoder::VideoToolbox) { 2 } else { 8 }).to_string();
    let args: Vec<&str> = match hw {
        Some(HwEncoder::VideoToolbox) => {
            // Bitrate scaled from ~12 Mbit/s for 1080p30 at "High"; lower CRF = higher quality = more bits.
            let base = match crf {
                0..=16 => 16.0,
                17..=19 => 12.0,
                _ => 8.0,
            };
            let scale = (w as f64 * h as f64 * fps as f64) / (1920.0 * 1080.0 * 30.0);
            let kbps = ((base * scale.max(0.25)) * 1000.0).round() as u64;
            return [
                "-c:v", "h264_videotoolbox",
                "-b:v", &format!("{kbps}k"),
                "-maxrate", &format!("{}k", kbps * 3 / 2),
                "-bufsize", &format!("{}k", kbps * 2),
                "-profile:v", "high",
                "-allow_sw", "1",
                "-g", &gop,
                "-pix_fmt", "yuv420p",
            ]
            .map(String::from)
            .to_vec();
        }
        Some(HwEncoder::Nvenc) => {
            // Constant quality: Good / High / Best. -cq matched to x264 with VMAF. Above 1080p,
            // spatial AQ is kept weak: at its default it starves busy moving detail (rain, leaves).
            // At High and Best up to 1080p, B-frames are off because they smooth away skin texture; -cq is then
            // two steps higher to keep the same file size.
            let small = w * h <= 1920 * 1080 && crf <= 19;
            let (p, cq) = match crf {
                0..=16 => ("p5", if small { "22" } else { "20" }),
                17..=19 => ("p5", if small { "24" } else { "22" }),
                _ => ("p4", "25"),
            };
            let (aq, bf) = if small { ("8", "0") } else { ("4", "3") };
            vec![
                "-c:v", "h264_nvenc",
                "-preset", p,
                "-tune", "hq",
                "-rc", "vbr",
                "-cq", cq,
                "-b:v", "0",
                "-spatial-aq", "1",
                "-aq-strength", aq,
                "-bf", bf,
                "-profile:v", "high",
                "-g", &gop,
                "-pix_fmt", "yuv420p",
            ]
        }
        Some(HwEncoder::Amf) => {
            // Constant QP: supported by every AMD encoder generation and predictable.
            let qp = match crf {
                0..=16 => "18",
                17..=19 => "21",
                _ => "24",
            };
            vec![
                "-c:v", "h264_amf",
                "-usage", "transcoding",
                "-quality", "quality",
                "-rc", "cqp",
                "-qp_i", qp,
                "-qp_p", qp,
                "-qp_b", qp,
                "-profile:v", "high",
                "-g", &gop,
                "-pix_fmt", "yuv420p",
            ]
        }
        Some(HwEncoder::Qsv) => {
            // Intelligent constant quality; Quick Sync takes NV12 (the same 4:2:0 picture).
            let q = match crf {
                0..=16 => "18",
                17..=19 => "21",
                _ => "24",
            };
            vec![
                "-c:v", "h264_qsv",
                "-preset", "medium",
                "-global_quality", q,
                "-profile:v", "high",
                "-g", &gop,
                "-pix_fmt", "nv12",
            ]
        }
        None => {
            return ["-c:v", "libx264", "-preset", preset, "-crf", &crf.to_string(), "-pix_fmt", "yuv420p", "-profile:v", "high"]
                .map(String::from)
                .to_vec();
        }
    };
    args.into_iter().map(String::from).collect()
}
