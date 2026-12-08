//! Beat detection check: detects the beats of songs and renders click tracks to listen to.
//!
//! cargo run --release -p storypix-engine --example beats_spike -- <ffmpeg> <models dir> <out dir> <song>...
//! Writes `<out dir>/<name>.beats.json` (the stored-data format) and `<name>.clicks.wav`.
//!
//! cargo run --release -p storypix-engine --example beats_spike -- --clicks <ffmpeg> <song> <marks.tsv> <out.wav>
//! Renders a click track from a list of `seconds<TAB>kind` lines, where kind is
//! `down`, `beat`, `fill` or `filldown` (filled-in beats click more softly).
use std::path::{Path, PathBuf};
use std::time::Instant;
use storypix_engine::{beats::Detector, media};

const SR: u32 = 22050;

fn tools(ffmpeg: &str) {
    let ffmpeg = PathBuf::from(ffmpeg);
    media::set_tools(media::Tools { ffprobe: ffmpeg.clone(), ffmpeg });
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args[1] == "--clicks" {
        tools(&args[2]);
        let marks = std::fs::read_to_string(&args[4])?;
        let marks: Vec<(f32, &str)> = marks.lines().filter_map(|l| l.split_once('\t')).map(|(t, k)| Ok((t.parse()?, k))).collect::<anyhow::Result<_>>()?;
        return click_track(Path::new(&args[3]), &marks, Path::new(&args[5]));
    }
    tools(&args[1]);
    let out = PathBuf::from(&args[3]);
    std::fs::create_dir_all(&out)?;

    let t = Instant::now();
    let mut detector = Detector::load(Path::new(&args[2]))?;
    println!("model load: {:.2}s", t.elapsed().as_secs_f64());

    for song in &args[4..] {
        let path = Path::new(song);
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        println!("\n=== {name}");
        let t = Instant::now();
        let mut steps = 0;
        let info = detector.detect(
            path,
            Box::new(move |p| {
                steps += 1;
                print!("{steps}:{:.0}% ", p * 100.0);
                true
            }),
        )?;
        println!("\nlength {:.1}s | detected in {:.2}s", info.length, t.elapsed().as_secs_f64());
        println!(
            "bpm {} ({}..{}) | beats {} | downbeats {} | first {:.2}s | last {:.2}s",
            info.bpm,
            info.bpm_min,
            info.bpm_max,
            info.beats.len(),
            info.downbeats.len(),
            info.beats.first().unwrap_or(&0.0),
            info.beats.last().unwrap_or(&0.0)
        );
        // confidence over 10 s stretches: does it pick out the shaky parts?
        let mut from = 0.0;
        while from < info.length {
            let mut c: Vec<f64> = info.beats.iter().zip(&info.beat_conf).filter(|(&t, _)| t >= from && t < from + 10.0).map(|(_, &c)| c).collect();
            c.sort_by(f64::total_cmp);
            if !c.is_empty() {
                let mean = c.iter().sum::<f64>() / c.len() as f64;
                println!("  {:>3.0}s  n={:<3} conf mean {mean:.2}  min {:.2}  median {:.2}", from, c.len(), c[0], c[c.len() / 2]);
            }
            from += 10.0;
        }
        std::fs::write(out.join(format!("{name}.beats.json")), serde_json::to_string(&info)?)?;

        let marks: Vec<(f32, &str)> = info.beats.iter().map(|&b| (b as f32, if info.downbeats.contains(&b) { "down" } else { "beat" })).collect();
        click_track(path, &marks, &out.join(format!("{name}.clicks.wav")))?;
    }
    Ok(())
}

/// The song (mono 22.05 kHz) with a click on each mark.
fn click_track(song: &Path, marks: &[(f32, &str)], out: &Path) -> anyhow::Result<()> {
    let mut mix: Vec<f32> = media::decode_audio_mono(song, SR)?.iter().map(|s| s * 0.6).collect();
    for &(at, kind) in marks {
        let (freq, amp) = match kind {
            "down" => (1760.0, 0.6),
            "beat" => (880.0, 0.4),
            "filldown" => (660.0, 0.3),
            _ => (440.0, 0.25),
        };
        let s0 = (at * SR as f32) as usize;
        for i in 0..(SR as usize / 25) {
            if let Some(x) = mix.get_mut(s0 + i) {
                let tt = i as f32 / SR as f32;
                *x += amp * (-tt * 60.0f32).exp() * (std::f32::consts::TAU * freq * tt).sin();
            }
        }
    }
    write_wav(out, &mix)?;
    println!("click track: {}", out.display());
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
