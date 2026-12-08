//! Beat detection check: runs beat-this on songs and writes a click track to listen to.
//!
//! cargo run --release -p storypix-engine --example beats_spike -- <ffmpeg> <models dir> <out dir> <song>...
//!
//! For each song prints timing + tempo stats and writes `<out dir>/<name>.clicks.wav`
//! (the song, mono 22.05 kHz, with a high click on each downbeat and a low click on each beat).
use beat_this::{calculate_bpm, BeatThis, RtenRuntime};
use std::path::{Path, PathBuf};
use std::time::Instant;
use storypix_engine::media;

const SR: u32 = 22050;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let ffmpeg = PathBuf::from(&args[1]);
    media::set_tools(media::Tools { ffprobe: ffmpeg.clone(), ffmpeg });
    let models = PathBuf::from(&args[2]);
    let out = PathBuf::from(&args[3]);
    std::fs::create_dir_all(&out)?;

    let t = Instant::now();
    let mut bt = BeatThis::new(&RtenRuntime, &models.join("mel_spectrogram.onnx"), &models.join("beat_this_small.onnx"))?;
    println!("model load: {:.2}s", t.elapsed().as_secs_f64());

    for song in &args[4..] {
        let path = Path::new(song);
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        println!("\n=== {name}");
        let t = Instant::now();
        let pcm = media::decode_audio_mono(path, SR)?;
        let dec = t.elapsed().as_secs_f64();
        let len = pcm.len() as f64 / SR as f64;
        let t = Instant::now();
        let a = bt.analyze_audio(&pcm, SR)?;
        let ana = t.elapsed().as_secs_f64();
        println!("length {:.1}s | decode {dec:.2}s | analyse {ana:.2}s ({:.0}x real time)", len, len / ana);
        // same thing fed in 10 s chunks (what a progress bar would use)
        let t = Instant::now();
        let mut st = bt.stream(SR)?;
        for c in pcm.chunks(SR as usize * 10) {
            st.push(c)?;
        }
        let pushed = t.elapsed().as_secs_f64();
        let s = st.finish()?;
        println!("  push {pushed:.2}s / finish {:.2}s", t.elapsed().as_secs_f64() - pushed);
        let max_diff = a.beats.iter().zip(&s.beats).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
        println!(
            "streamed in 10s chunks: {:.2}s | beats {} vs {} | downbeats {} vs {} | max beat diff {:.4}s",
            t.elapsed().as_secs_f64(),
            s.beats.len(),
            a.beats.len(),
            s.downbeats.len(),
            a.downbeats.len(),
            max_diff
        );

        let bpm = calculate_bpm(&a);
        let ibi: Vec<f32> = a.beats.windows(2).map(|w| w[1] - w[0]).collect();
        let mean = ibi.iter().sum::<f32>() / ibi.len().max(1) as f32;
        let sd = (ibi.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / ibi.len().max(1) as f32).sqrt();
        // local tempo over 8-beat windows
        let local: Vec<f32> = a.beats.windows(9).map(|w| 60.0 * 8.0 / (w[8] - w[0])).collect();
        let (lo, hi) = local.iter().fold((f32::MAX, 0f32), |(l, h), &x| (l.min(x), h.max(x)));
        println!(
            "beats {} | downbeats {} | first beat {:.2}s | last beat {:.2}s",
            a.beats.len(),
            a.downbeats.len(),
            a.beats.first().unwrap_or(&0.0),
            a.beats.last().unwrap_or(&0.0)
        );
        println!("bpm {:?} | local bpm {lo:.1}..{hi:.1} | beat gap {mean:.3}s ± {sd:.3}s", bpm);
        // beats per bar histogram
        let mut bars = std::collections::BTreeMap::<usize, usize>::new();
        for w in a.downbeats.windows(2) {
            let n = a.beats.iter().filter(|&&b| b >= w[0] - 0.01 && b < w[1] - 0.01).count();
            *bars.entry(n).or_default() += 1;
        }
        println!("beats per bar: {bars:?}");
        // biggest tempo jumps (beat gap vs. previous 4)
        let mut jumps: Vec<(f32, f32)> = (4..ibi.len())
            .map(|i| {
                let prev = ibi[i - 4..i].iter().sum::<f32>() / 4.0;
                (a.beats[i], (ibi[i] / prev - 1.0).abs())
            })
            .collect();
        jumps.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap());
        let top: Vec<String> = jumps.iter().take(5).map(|(t, j)| format!("{:.0}s {:+.0}%", t, j * 100.0)).collect();
        println!("largest beat-gap changes: {}", top.join(", "));

        // click track
        let mut mix: Vec<f32> = pcm.iter().map(|s| s * 0.6).collect();
        let click = |mix: &mut Vec<f32>, at: f32, freq: f32, amp: f32| {
            let s0 = (at * SR as f32) as usize;
            for i in 0..(SR as usize / 25) {
                if let Some(x) = mix.get_mut(s0 + i) {
                    let tt = i as f32 / SR as f32;
                    *x += amp * (-tt * 60.0).exp() * (std::f32::consts::TAU * freq * tt).sin();
                }
            }
        };
        let down: std::collections::HashSet<u32> = a.downbeats.iter().map(|d| (d * 1000.0).round() as u32).collect();
        for &b in &a.beats {
            let is_down = down.contains(&((b * 1000.0).round() as u32));
            click(&mut mix, b, if is_down { 1760.0 } else { 880.0 }, if is_down { 0.6 } else { 0.4 });
        }
        let wav = out.join(format!("{name}.clicks.wav"));
        write_wav(&wav, &mix)?;
        println!("click track: {}", wav.display());
    }
    Ok(())
}

fn write_wav(path: &Path, s: &[f32]) -> anyhow::Result<()> {
    let data: Vec<u8> = s.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut f = Vec::with_capacity(44 + data.len());
    f.extend_from_slice(b"RIFF");
    f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    f.extend_from_slice(b"WAVEfmt ");
    f.extend_from_slice(&16u32.to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes()); // PCM
    f.extend_from_slice(&1u16.to_le_bytes()); // mono
    f.extend_from_slice(&SR.to_le_bytes());
    f.extend_from_slice(&(SR * 2).to_le_bytes());
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&16u16.to_le_bytes());
    f.extend_from_slice(b"data");
    f.extend_from_slice(&(data.len() as u32).to_le_bytes());
    f.extend_from_slice(&data);
    std::fs::write(path, f)?;
    Ok(())
}
