use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

// The beat detection model is not kept in the repository. It is downloaded once into
// `models/`, from one exact commit, and checked against a known SHA-256 fingerprint.
const MODEL_URL: &str = "https://raw.githubusercontent.com/danigb/beat-this-rs/1ae768e78f1ad83b0ed3886241dc29ffde853c40/models";
const MODELS: [(&str, &str); 2] = [
    ("beat_this_small.onnx", "a5f8d39d989f31859454ba27afe61c5317ca95e4d9373e6853e5361b8937172f"),
    ("mel_spectrogram.onnx", "fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9"),
];

fn main() {
    fetch_models();
    tauri_build::build()
}

fn fetch_models() {
    let dir = Path::new("models");
    fs::create_dir_all(dir).expect("could not create the models folder");
    for (name, sha) in MODELS {
        let file = dir.join(name);
        println!("cargo:rerun-if-changed={}", file.display());
        if fingerprint(&file).as_deref() == Some(sha) {
            continue;
        }
        let url = format!("{MODEL_URL}/{name}");
        let part = Path::new(&env::var("OUT_DIR").unwrap()).join(name);
        let done = Command::new("curl")
            .args(["--fail", "--silent", "--show-error", "--location", "--retry", "3", "--proto", "=https", "--output"])
            .arg(&part)
            .arg(&url)
            .status()
            .expect("could not run curl to download the beat detection model");
        assert!(done.success(), "could not download {url}");
        let got = fingerprint(&part).unwrap_or_default();
        assert!(got == sha, "{url} does not match the expected fingerprint ({got})");
        fs::copy(&part, &file).expect("could not save the beat detection model");
    }
}

fn fingerprint(file: &Path) -> Option<String> {
    let bytes = fs::read(file).ok()?;
    Some(Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect())
}
