//! On-device, multilingual dictation. Audio and model bytes never leave this process.

use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const CANCELLED: &str = "Local transcription cancelled.";
const INVALID: &str = "The recording must be a valid mono PCM16 WAV, up to 60 seconds.";
const TARGET_RATE: usize = 16_000;
const MAX_BYTES: usize = 24 * 1024 * 1024;

/// Run on a worker. The shared flag stops resampling and the native inference loop.
pub fn transcribe(model: &Path, wav: &[u8], cancelled: Arc<AtomicBool>) -> Result<String, String> {
    use whispercpp::{Context, ContextParams, Params, SamplingStrategy};
    check_cancelled(&cancelled)?;
    let samples = audio(wav, &cancelled)?;
    if samples.iter().all(|sample| *sample == 0.0) {
        return Ok(String::new());
    }
    let verified = crate::voice_model::load(model, &cancelled)?;
    check_cancelled(&cancelled)?;
    let context = Arc::new(
        Context::new(verified.path(), ContextParams::new().with_use_gpu(false)).map_err(|e| format!("Couldn't load the local voice model: {e}"))?,
    );
    drop(verified);
    check_cancelled(&cancelled)?;
    let mut state = context.create_state().map_err(|e| format!("Couldn't prepare local transcription: {e}"))?;
    let mut params = Params::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language("auto").map_err(|e| e.to_string())?;
    // The safe binding caps this at one thread to avoid native thread-creation termination.
    params.set_n_threads(1).set_translate(false).set_no_context(true).set_suppress_blank(true).set_suppress_nst(true).silence_print_toggles();
    let flag = Arc::clone(&cancelled);
    params.set_abort_callback(move || flag.load(Ordering::Relaxed));
    let result = state.full(&params, &samples);
    check_cancelled(&cancelled)?;
    result.map_err(|e| format!("Local transcription failed: {e}"))?;
    let mut text = String::new();
    for index in 0..state.n_segments() {
        check_cancelled(&cancelled)?;
        let segment = state.segment(index).ok_or("Local transcription returned an invalid segment.")?;
        let part = segment.text().map_err(|e| format!("Couldn't read the local transcript: {e}"))?;
        if text.len().saturating_add(part.len()) > crate::MAX_PROMPT {
            return Err("The local transcript is too long.".into());
        }
        text.push_str(part);
    }
    Ok(text.trim().to_owned())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
}

fn audio(wav: &[u8], cancelled: &AtomicBool) -> Result<Vec<f32>, String> {
    check_cancelled(cancelled)?;
    if wav.len() > MAX_BYTES
        || wav.get(..4) != Some(b"RIFF")
        || wav.get(8..12) != Some(b"WAVE")
        || (u32_at(wav, 4)? as usize).checked_add(8) != Some(wav.len())
    {
        return Err(INVALID.into());
    }
    let mut rate = None;
    let mut pcm = None;
    let mut offset = 12_usize;
    let mut chunks = 0;
    while offset < wav.len() {
        check_cancelled(cancelled)?;
        chunks += 1;
        if chunks > 128 {
            return Err(INVALID.into());
        }
        let tag = wav.get(offset..offset + 4).ok_or(INVALID)?;
        let size = u32_at(wav, offset + 4)? as usize;
        let start = offset.checked_add(8).ok_or(INVALID)?;
        let end = start.checked_add(size).ok_or(INVALID)?;
        let chunk = wav.get(start..end).ok_or(INVALID)?;
        match tag {
            b"fmt " => {
                let sample_rate = u32_at(chunk, 4)?;
                if rate.is_some()
                    || chunk.len() < 16
                    || u16_at(chunk, 0)? != 1
                    || u16_at(chunk, 2)? != 1
                    || sample_rate == 0
                    || sample_rate > 192_000
                    || u32_at(chunk, 8)? != sample_rate * 2
                    || u16_at(chunk, 12)? != 2
                    || u16_at(chunk, 14)? != 16
                {
                    return Err(INVALID.into());
                }
                rate = Some(sample_rate as usize);
            }
            b"data" if pcm.is_some() => return Err(INVALID.into()),
            b"data" => pcm = Some(chunk),
            _ => {}
        }
        offset = end.checked_add(size % 2).filter(|end| *end <= wav.len()).ok_or(INVALID)?;
    }
    let (rate, pcm) = (rate.ok_or(INVALID)?, pcm.ok_or(INVALID)?);
    let frames = pcm.len() / 2;
    if !pcm.len().is_multiple_of(2) || frames == 0 || frames > rate * 60 {
        return Err(INVALID.into());
    }
    let count = usize::try_from(frames as u64 * TARGET_RATE as u64 / rate as u64).map_err(|_| INVALID)?;
    if count < 201 {
        return Err("The recording is too short to transcribe.".into());
    }
    let mut samples = Vec::new();
    samples.try_reserve_exact(count).map_err(|_| "Not enough memory to read the recording.")?;
    // shortcut: linear resampling has no anti-alias filter; replace it if high-frequency audio needs higher fidelity.
    for output in 0..count {
        if output.is_multiple_of(1024) {
            check_cancelled(cancelled)?;
        }
        let position = output as u64 * rate as u64;
        let frame = usize::try_from(position / TARGET_RATE as u64).map_err(|_| INVALID)?;
        let fraction = (position % TARGET_RATE as u64) as f32 / TARGET_RATE as f32;
        let current = sample(pcm, frame)?;
        let next = sample(pcm, frame.saturating_add(1).min(frames - 1))?;
        samples.push(current + (next - current) * fraction);
    }
    Ok(samples)
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let chunk = bytes.get(offset..offset.checked_add(4).ok_or(INVALID)?).ok_or(INVALID)?;
    Ok(u32::from_le_bytes(chunk.try_into().map_err(|_| INVALID)?))
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let chunk = bytes.get(offset..offset.checked_add(2).ok_or(INVALID)?).ok_or(INVALID)?;
    Ok(u16::from_le_bytes(chunk.try_into().map_err(|_| INVALID)?))
}

fn sample(bytes: &[u8], frame: usize) -> Result<f32, String> {
    let offset = frame.checked_mul(2).ok_or(INVALID)?;
    let chunk = bytes.get(offset..offset.checked_add(2).ok_or(INVALID)?).ok_or(INVALID)?;
    Ok(f32::from(i16::from_le_bytes(chunk.try_into().map_err(|_| INVALID)?)) / 32768.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, frames: &[i16], extra: bool) -> Vec<u8> {
        let mut chunks = Vec::new();
        if extra {
            chunks.extend_from_slice(b"FLLR\x03\0\0\0pad\0");
        }
        chunks.extend_from_slice(b"fmt \x10\0\0\0\x01\0\x01\0");
        chunks.extend_from_slice(&rate.to_le_bytes());
        chunks.extend_from_slice(&(rate * 2).to_le_bytes());
        chunks.extend_from_slice(b"\x02\0\x10\0data");
        chunks.extend_from_slice(&((frames.len() * 2) as u32).to_le_bytes());
        for value in frames {
            chunks.extend_from_slice(&value.to_le_bytes());
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&((chunks.len() + 4) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&chunks);
        out
    }

    #[test]
    fn decodes_capture_audio_and_resamples_real_rates_with_extra_chunks() {
        let go = AtomicBool::new(false);
        let original: Vec<i16> = (0..24_000).map(|n| if n < 12_000 { -16_384 } else { 16_384 }).collect();
        let decoded = audio(&wav(24_000, &original, true), &go).unwrap();
        assert_eq!(decoded.len(), TARGET_RATE);
        assert_eq!(decoded[0], -0.5);
        assert_eq!(decoded[8_000], 0.5);
        let unchanged = audio(&wav(16_000, &[i16::MIN; 320], false), &go).unwrap();
        assert_eq!(unchanged, vec![-1.0; 320]);
    }

    #[test]
    fn refuses_truncated_wrong_format_long_and_cancelled_audio() {
        let go = AtomicBool::new(false);
        let valid = wav(16_000, &[0; 320], false);
        for end in [0, 11, 35, valid.len() - 1] {
            assert!(audio(&valid[..end], &go).is_err());
        }
        for (offset, value) in [(20, 3), (22, 2), (34, 8)] {
            let mut broken = valid.clone();
            broken[offset] = value;
            assert!(audio(&broken, &go).is_err());
        }
        assert!(audio(&wav(1, &[0; 61], false), &go).is_err());
        assert!(audio(&wav(16_000, &[0; 2], false), &go).is_err());
        assert_eq!(audio(&valid, &AtomicBool::new(true)).unwrap_err(), CANCELLED);
        assert_eq!(transcribe(Path::new("does-not-exist"), &valid, Arc::new(AtomicBool::new(true))).unwrap_err(), CANCELLED);
    }

    #[test]
    fn digital_silence_returns_no_hallucinated_text_without_loading_a_model() {
        assert_eq!(transcribe(Path::new("does-not-exist"), &wav(16_000, &[0; 320], false), Arc::new(AtomicBool::new(false))).unwrap(), "");
    }
}
