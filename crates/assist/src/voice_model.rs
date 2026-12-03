//! Install and read the multilingual Whisper base model used for offline dictation.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.bin";
const SHA256: &str = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe";
const DAMAGED: &str = "The local voice model is incomplete or damaged. Download the model again.";
const SIZE: u64 = 147_951_465;
const FILENAME: &str = "ggml-base.bin";

/// The model belongs to WordCraft's user settings and survives an application update.
pub fn path(settings: &Path) -> PathBuf {
    settings.join("voice-models").join(FILENAME)
}

/// A cheap availability check for the composer. Inference verifies the actual bytes.
pub fn installed(settings: &Path) -> bool {
    path(settings).metadata().is_ok_and(|m| m.is_file() && m.len() == SIZE)
}

/// Download without credentials and publish only a complete, verified model. Run on a worker.
pub fn install(settings: &Path, cancelled: &AtomicBool) -> Result<(), String> {
    let target = path(settings);
    let dir = target.parent().ok_or("No voice model folder is available.")?;
    fs::create_dir_all(dir).map_err(|e| format!("Couldn't create the voice model folder: {e}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("Couldn't create the voice model file: {e}"))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(900)))
        .build()
        .into();
    check_cancelled(cancelled)?;
    let response = agent.get(URL).call().map_err(|e| format!("Couldn't download the voice model: {e}"))?;
    let reader = response.into_body().into_with_config().limit(SIZE + 1).reader();
    copy_verified(reader, temp.as_file_mut(), SIZE, SHA256, cancelled)?;
    temp.as_file().sync_all().map_err(|e| format!("Couldn't save the voice model: {e}"))?;
    check_cancelled(cancelled)?;
    temp.persist(target).map_err(|e| format!("Couldn't install the voice model: {}", e.error))?;
    Ok(())
}

/// The path-only native loader must open the exact bytes we verified, even during a reinstall.
pub(crate) fn load(model: &Path, cancelled: &AtomicBool) -> Result<tempfile::NamedTempFile, String> {
    check_cancelled(cancelled)?;
    let file = File::open(model).map_err(|e| format!("Couldn't open the local voice model. Download it in the Assistant pane: {e}"))?;
    if file.metadata().map_err(|e| e.to_string())?.len() != SIZE {
        return Err(DAMAGED.into());
    }
    let mut snapshot = tempfile::NamedTempFile::new().map_err(|e| format!("Couldn't prepare the local voice model: {e}"))?;
    copy_verified(file, snapshot.as_file_mut(), SIZE, SHA256, cancelled)?;
    Ok(snapshot)
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) { Err("Voice model operation cancelled.".into()) } else { Ok(()) }
}

fn copy_verified(mut input: impl Read, mut out: impl Write, size: u64, digest: &str, cancelled: &AtomicBool) -> Result<(), String> {
    let mut hasher = Sha256::new();
    let mut remaining = size;
    let mut buffer = [0u8; 32 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let read = input.read(&mut buffer).map_err(|e| format!("Couldn't read the voice model: {e}"))?;
        if read == 0 {
            break;
        }
        remaining = remaining.checked_sub(read as u64).ok_or(DAMAGED)?;
        let chunk = &buffer[..read];
        hasher.update(chunk);
        out.write_all(chunk).map_err(|e| format!("Couldn't store the voice model: {e}"))?;
    }
    let actual: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if remaining != 0 || actual != digest {
        return Err(DAMAGED.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_exact_verified_model_bytes_and_rejects_damage_and_cancellation() {
        let input = b"small synthetic model";
        let digest = "aa299f59016fe309a5c4b4ffd55b0598e8be2e6995b1abd9759a573cac111100";
        let size = input.len() as u64;
        let mut out = Vec::new();
        let go = AtomicBool::new(false);
        copy_verified(Cursor::new(input), &mut out, size, digest, &go).unwrap();
        assert_eq!(out.as_slice(), input);
        for (size, hash) in [(size, "wrong"), (size - 1, digest), (size + 1, digest)] {
            assert!(copy_verified(Cursor::new(input), std::io::sink(), size, hash, &go).is_err());
        }
        let mut cancelled = Vec::new();
        assert!(copy_verified(Cursor::new(input), &mut cancelled, size, digest, &AtomicBool::new(true)).is_err());
        assert!(cancelled.is_empty());
    }
}
