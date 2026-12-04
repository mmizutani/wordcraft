//! Short microphone recordings stay in memory until the person chooses to transcribe them.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
};
use std::time::Duration;

const MAX_SECONDS: u32 = 60;
const MAX_RATE: u32 = 192_000;
const CANCELLED: &str = "Recording cancelled";

enum Control {
    Stop,
    Cancel,
    #[cfg(not(target_os = "linux"))]
    Failed(String),
}

pub(super) struct Recording {
    control: Sender<Control>,
    cancelled: Arc<AtomicBool>,
    result: Receiver<Result<Vec<u8>, String>>,
    ended: bool,
}

impl Recording {
    pub(super) fn start() -> Result<Self, String> {
        let (control, commands) = mpsc::channel();
        let (sender, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let callback = control.clone();
        std::thread::Builder::new()
            .name("wordcraft-microphone".into())
            .spawn(move || {
                let answer = capture(commands, callback, &flag);
                let _ = sender.send(answer);
            })
            .map_err(|e| format!("Could not start microphone recording: {e}"))?;
        Ok(Self { control, cancelled, result, ended: false })
    }

    #[cfg(test)]
    pub(super) fn completed(answer: Result<Vec<u8>, String>) -> Self {
        let (control, _) = mpsc::channel();
        let (sender, result) = mpsc::channel();
        sender.send(answer).unwrap();
        Self { control, cancelled: Arc::new(AtomicBool::new(false)), result, ended: false }
    }

    pub(super) fn stop(&self) {
        let _ = self.control.send(Control::Stop);
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.control.send(Control::Cancel);
    }

    pub(super) fn poll(&mut self) -> Option<Result<Vec<u8>, String>> {
        if self.ended {
            return None;
        }
        let answer = match self.result.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("Microphone recording ended unexpectedly".into()),
        };
        self.ended = true;
        Some(answer)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Pcm {
    rate: u32,
    #[cfg(any(not(target_os = "linux"), test))]
    channels: usize,
    samples: Vec<i16>,
    limit: usize,
}

impl Pcm {
    fn new(rate: u32, channels: u16) -> Result<Self, String> {
        if rate == 0 || rate > MAX_RATE || channels == 0 || channels > 32 {
            return Err("The microphone's audio format is unsupported".into());
        }
        let limit = rate as usize * MAX_SECONDS as usize;
        Ok(Self {
            rate,
            #[cfg(any(not(target_os = "linux"), test))]
            channels: usize::from(channels),
            samples: Vec::with_capacity(limit),
            limit,
        })
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn append<T: Copy>(&mut self, input: &[T], convert: impl Fn(T) -> f64) {
        for frame in input.chunks_exact(self.channels).take(self.limit.saturating_sub(self.samples.len())) {
            let mono = frame
                .iter()
                .map(|sample| {
                    let value = convert(*sample);
                    if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 }
                })
                .sum::<f64>()
                / self.channels as f64;
            self.samples.push(if mono <= -1.0 { i16::MIN } else { (mono * f64::from(i16::MAX)).round() as i16 });
        }
    }

    fn wav(&self) -> Result<Vec<u8>, String> {
        if self.samples.is_empty() {
            return Err("No microphone audio was captured. Check microphone access in system settings".into());
        }
        let bytes = (self.samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&self.rate.to_le_bytes());
        wav.extend_from_slice(&(self.rate * 2).to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&bytes.to_le_bytes());
        for sample in &self.samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        Ok(wav)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "freebsd", target_os = "netbsd", target_os = "dragonfly"))]
fn capture(commands: Receiver<Control>, callback: Sender<Control>, cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::Mutex;
    if cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let device = cpal::default_host().default_input_device().ok_or("No microphone is available")?;
    let config = device.default_input_config().map_err(audio_error)?;
    let pcm = Arc::new(Mutex::new(Pcm::new(config.sample_rate().0, config.channels())?));
    let stream = match config.sample_format() {
        cpal::SampleFormat::I8 => input::<i8>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::I16 => input::<i16>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::I32 => input::<i32>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::I64 => input::<i64>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::U8 => input::<u8>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::U16 => input::<u16>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::U32 => input::<u32>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::U64 => input::<u64>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::F32 => input::<f32>(&device, config.into(), &pcm, callback),
        cpal::SampleFormat::F64 => input::<f64>(&device, config.into(), &pcm, callback),
        _ => return Err("The microphone's sample format is unsupported".into()),
    }?;
    if cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    match commands.try_recv() {
        Ok(Control::Stop | Control::Cancel) => return Err("Recording stopped before audio began".into()),
        Ok(Control::Failed(error)) => return Err(error),
        Err(_) => {}
    }
    stream.play().map_err(audio_error)?;
    let finish = commands.recv_timeout(Duration::from_secs(u64::from(MAX_SECONDS)));
    drop(stream);
    if cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    match finish {
        Ok(Control::Failed(error)) => return Err(error),
        Ok(Control::Cancel) => return Err(CANCELLED.into()),
        _ => {}
    }
    pcm.lock().map_err(|_| "The microphone audio buffer is unavailable".to_owned())?.wav()
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "freebsd", target_os = "netbsd", target_os = "dragonfly"))]
fn audio_error(error: impl std::fmt::Display) -> String {
    format!("Could not record from the microphone: {error}. Check microphone access in system settings")
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "freebsd", target_os = "netbsd", target_os = "dragonfly"))]
fn input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    pcm: &Arc<std::sync::Mutex<Pcm>>,
    control: Sender<Control>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f64: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;
    let pcm = Arc::clone(pcm);
    let errors = control.clone();
    device
        .build_input_stream(
            &config,
            move |samples: &[T], _| {
                if let Ok(mut pcm) = pcm.lock() {
                    pcm.append(samples, |s| cpal::Sample::to_sample::<f64>(s));
                    if pcm.samples.len() == pcm.limit {
                        let _ = control.send(Control::Stop);
                    }
                } else {
                    let _ = control.send(Control::Failed("The microphone audio buffer is unavailable".into()));
                }
            },
            move |error| {
                let _ = errors.send(Control::Failed(audio_error(error)));
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(audio_error)
}

#[cfg(target_os = "linux")]
fn capture(commands: Receiver<Control>, _callback: Sender<Control>, cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    use std::process::{Command, Stdio};
    if cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    // ALSA's development package is not a build requirement; use its installed recorder on Linux.
    let mut recorder = Command::new("arecord");
    recorder.env_clear();
    for key in ["PATH", "HOME", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "PULSE_SERVER"] {
        if let Some(value) = std::env::var_os(key) {
            recorder.env(key, value);
        }
    }
    let child = recorder
        .args(["-q", "-r", "16000", "-c", "1", "-f", "S16_LE", "-t", "raw", "-d", "60", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start the microphone: {e}. Install alsa-utils to provide arecord"))?;
    capture_child(child, commands, cancelled)
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn capture_child(mut child: std::process::Child, commands: Receiver<Control>, cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The microphone audio pipe is unavailable".into());
    };
    let reader = std::thread::Builder::new().name("wordcraft-microphone-audio".into()).spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(u64::from(16_000 * MAX_SECONDS * 2)).read_to_end(&mut bytes).map(|_| bytes)
    });
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not read microphone audio: {error}"));
        }
    };
    let started = std::time::Instant::now();
    let end = loop {
        match commands.recv_timeout(Duration::from_millis(50)) {
            Ok(control) => break Ok(control),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(Control::Cancel),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => {
                break Err("The microphone could not record audio. Check the default input device and microphone access".to_owned());
            }
            Ok(Some(_)) => break Ok(Control::Stop),
            Err(error) => break Err(format!("Could not finish microphone recording: {error}")),
            _ => {}
        }
        if started.elapsed() >= Duration::from_secs(u64::from(MAX_SECONDS)) {
            break Ok(Control::Stop);
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let bytes = reader
        .join()
        .map_err(|_| "Could not finish reading microphone audio".to_owned())?
        .map_err(|e| format!("Could not read microphone audio: {e}"))?;
    if cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    match end? {
        Control::Cancel => return Err(CANCELLED.into()),
        #[cfg(not(target_os = "linux"))]
        Control::Failed(error) => return Err(error),
        Control::Stop => {}
    }
    let mut pcm = Pcm::new(16_000, 1)?;
    pcm.samples.extend(bytes.as_chunks::<2>().0.iter().take(pcm.limit).copied().map(i16::from_le_bytes));
    pcm.wav()
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn capture(_commands: Receiver<Control>, _callback: Sender<Control>, _cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    Err("Microphone recording is unavailable on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_recording_cancels_and_disconnected_worker_is_reported_once() {
        let (control, commands) = mpsc::channel();
        let (sender, result) = mpsc::channel();
        let flag = Arc::new(AtomicBool::new(false));
        let mut recording = Recording { control, cancelled: Arc::clone(&flag), result, ended: false };
        recording.stop();
        assert!(matches!(commands.try_recv(), Ok(Control::Stop)));
        assert!(recording.poll().is_none());
        drop(sender);
        assert!(recording.poll().unwrap().is_err());
        assert!(recording.poll().is_none());
        drop(recording);
        assert!(flag.load(Ordering::Acquire));
        assert!(matches!(commands.try_recv(), Ok(Control::Cancel)));
    }

    #[cfg(unix)]
    #[test]
    fn linux_recorder_pipe_returns_audio_and_cancel_reaps_child() {
        use std::process::{Command, Stdio};
        let child = Command::new("sh").args(["-c", "printf '\\001\\000\\377\\177'"]).stdout(Stdio::piped()).spawn().unwrap();
        let (_control, commands) = mpsc::channel();
        let wav = capture_child(child, commands, &AtomicBool::new(false)).unwrap();
        assert_eq!(&wav[44..], &[1, 0, 255, 127]);

        let child = Command::new("sh").args(["-c", "while :; do :; done"]).stdout(Stdio::piped()).spawn().unwrap();
        let pid = child.id();
        let (control, commands) = mpsc::channel();
        control.send(Control::Cancel).unwrap();
        assert_eq!(capture_child(child, commands, &AtomicBool::new(false)).unwrap_err(), CANCELLED);
        let alive = Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap();
        assert!(!alive.success());
    }

    #[test]
    fn stereo_is_downmixed_and_saved_as_pcm_wav() {
        let mut pcm = Pcm::new(16_000, 2).unwrap();
        pcm.append(&[1.0, -1.0, 0.5, 0.5, -1.0, -1.0], |s| s);
        let wav = pcm.wav().unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(&wav[22..24], &1_u16.to_le_bytes());
        assert_eq!(&wav[24..28], &16_000_u32.to_le_bytes());
        assert_eq!(&wav[40..44], &6_u32.to_le_bytes());
        assert_eq!(&wav[44..], &[0, 0, 0, 64, 0, 128]);
    }

    #[test]
    fn recording_is_bounded_and_nonfinite_samples_are_silence() {
        let mut pcm = Pcm::new(1, 1).unwrap();
        pcm.append(&[f64::NAN, f64::INFINITY], |s| s);
        pcm.append(&[1.5; 100], |s| s);
        assert_eq!(pcm.samples.len(), 60);
        assert_eq!(&pcm.samples[..3], &[0, 0, i16::MAX]);
    }

    #[test]
    fn invalid_formats_and_empty_recordings_fail() {
        for (rate, channels) in [(0, 1), (MAX_RATE + 1, 1), (16_000, 0), (16_000, 33)] {
            assert!(Pcm::new(rate, channels).is_err());
        }
        assert!(Pcm::new(16_000, 1).unwrap().wav().is_err());
    }
}
