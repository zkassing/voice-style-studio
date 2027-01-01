use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

struct SharedRecState {
    recording: AtomicBool,
    paused: AtomicBool,
    samples: Mutex<Vec<f32>>,
    sample_rate: Mutex<u32>,
    device_name: Mutex<String>,
    levels: Mutex<VecDeque<f32>>,
    rms: Mutex<f32>,
}

impl SharedRecState {
    fn new() -> Self {
        let mut lv = VecDeque::with_capacity(52);
        for _ in 0..52 {
            lv.push_back(0.0);
        }
        Self {
            recording: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            samples: Mutex::new(Vec::new()),
            sample_rate: Mutex::new(48000),
            device_name: Mutex::new(String::new()),
            levels: Mutex::new(lv),
            rms: Mutex::new(0.0),
        }
    }

    fn push_mono_chunk(&self, mono: &[f32]) {
        if mono.is_empty() {
            return;
        }
        let sr = (*self.sample_rate.lock()).max(8000) as usize;
        // Split into ~16ms sub-frames for vivid, ultra-responsive waveform updates
        let sub_len = (sr / 60).max(128);
        let paused = self.paused.load(Ordering::Relaxed);

        let mut latest_level = 0.0f32;
        {
            let mut lv = self.levels.lock();
            for sub in mono.chunks(sub_len) {
                let mut sum_sq = 0.0f32;
                let mut peak = 0.0f32;
                for &s in sub {
                    let a = s.abs();
                    if a > peak {
                        peak = a;
                    }
                    sum_sq += s * s;
                }
                let rms = (sum_sq / sub.len() as f32).sqrt();
                let hybrid = rms * 0.62 + peak * 0.38;
                // Logarithmic perceptual dB mapping: -58 dB floor -> 0.0, -10 dB loud speech -> 1.0
                let db = 20.0 * (hybrid.max(1e-5)).log10();
                let norm = ((db + 58.0) / 48.0).clamp(0.0, 1.0);
                // Slight gamma lift so quiet conversational speech stays clearly visible
                let visual = norm.powf(0.82);
                latest_level = visual;
                if !paused {
                    if lv.len() >= 52 {
                        lv.pop_front();
                    }
                    lv.push_back(visual);
                }
            }
        }
        *self.rms.lock() = latest_level;

        if !paused {
            self.samples.lock().extend_from_slice(mono);
        }
    }

    fn elapsed_seconds(&self) -> f64 {
        let sr = (*self.sample_rate.lock()).max(1) as f64;
        let len = self.samples.lock().len() as f64;
        len / sr
    }
}

enum RecCmd {
    Start(mpsc::Sender<Result<(String, u32), String>>),
    Stop(mpsc::Sender<()>),
}

pub struct NativeRecorder {
    tx: Mutex<mpsc::Sender<RecCmd>>,
    shared: Arc<SharedRecState>,
}

impl NativeRecorder {
    pub fn new() -> Self {
        let shared = Arc::new(SharedRecState::new());
        let shared_thread = Arc::clone(&shared);
        let (tx, rx) = mpsc::channel::<RecCmd>();

        std::thread::spawn(move || {
            let mut active_stream: Option<Stream> = None;
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    RecCmd::Start(reply) => {
                        drop(active_stream.take());
                        match start_cpal_stream(Arc::clone(&shared_thread)) {
                            Ok((stream, dev_name, sr)) => {
                                active_stream = Some(stream);
                                let _ = reply.send(Ok((dev_name, sr)));
                            }
                            Err(e) => {
                                shared_thread.recording.store(false, Ordering::SeqCst);
                                let _ = reply.send(Err(e));
                            }
                        }
                    }
                    RecCmd::Stop(reply) => {
                        drop(active_stream.take());
                        shared_thread.recording.store(false, Ordering::SeqCst);
                        shared_thread.paused.store(false, Ordering::SeqCst);
                        let _ = reply.send(());
                    }
                }
            }
            drop(active_stream);
        });

        Self {
            tx: Mutex::new(tx),
            shared,
        }
    }

    pub fn has_input_device() -> bool {
        cpal::default_host().default_input_device().is_some()
    }

    /// 尝试打开并立即释放默认麦克风输入流（用于 Windows 真实探测 WASAPI 权限并向系统隐私列表登记）
    #[cfg(not(target_os = "macos"))]
    pub fn probe_input_stream() -> Result<(), String> {
        let dummy = Arc::new(SharedRecState::new());
        let (stream, _, _) = start_cpal_stream(dummy)?;
        drop(stream);
        Ok(())
    }

    pub fn start(&self) -> Result<Value, String> {
        {
            self.shared.samples.lock().clear();
            let mut lv = self.shared.levels.lock();
            lv.clear();
            for _ in 0..52 {
                lv.push_back(0.0);
            }
            *self.shared.rms.lock() = 0.0;
        }
        self.shared.paused.store(false, Ordering::SeqCst);
        self.shared.recording.store(true, Ordering::SeqCst);

        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .lock()
            .send(RecCmd::Start(reply_tx))
            .map_err(|_| "录音线程未就绪".to_string())?;
        let (device_name, sample_rate) = reply_rx
            .recv()
            .map_err(|_| "启动原生录音失败".to_string())??;

        Ok(json!({
            "ok": true,
            "device_name": device_name,
            "sample_rate": sample_rate,
        }))
    }

    pub fn set_paused(&self, paused: bool) -> Value {
        self.shared.paused.store(paused, Ordering::SeqCst);
        self.status()
    }

    pub fn status(&self) -> Value {
        let recording = self.shared.recording.load(Ordering::Relaxed);
        let paused = self.shared.paused.load(Ordering::Relaxed);
        let elapsed = self.shared.elapsed_seconds();
        let rms = *self.shared.rms.lock();
        let levels: Vec<f32> = self.shared.levels.lock().iter().copied().collect();
        let device_name = self.shared.device_name.lock().clone();
        json!({
            "recording": recording,
            "paused": paused,
            "elapsed_seconds": (elapsed * 100.0).round() / 100.0,
            "rms": rms,
            "levels": levels,
            "device_name": device_name,
        })
    }

    pub fn snapshot_to_wav16k(&self, dest: &Path) -> Result<(f64, u64), String> {
        let (samples, sr) = {
            let s = self.shared.samples.lock().clone();
            let r = *self.shared.sample_rate.lock();
            (s, r)
        };
        if samples.is_empty() {
            return Err("当前录音尚未采集到音频数据".to_string());
        }
        let dur = samples.len() as f64 / sr.max(1) as f64;
        let bytes_written = write_wav_16k_mono(&samples, sr, dest)?;
        Ok((dur, bytes_written))
    }

    pub fn finish_to_wav16k(&self, dest: &Path) -> Result<f64, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.lock().send(RecCmd::Stop(reply_tx));
        let _ = reply_rx.recv();

        let (samples, sr) = {
            let mut guard = self.shared.samples.lock();
            let taken = std::mem::take(&mut *guard);
            let r = *self.shared.sample_rate.lock();
            (taken, r)
        };
        if samples.is_empty() {
            return Err("未录到有效声音，请确认麦克风权限与输入设备".to_string());
        }
        let dur = samples.len() as f64 / sr.max(1) as f64;
        write_wav_16k_mono(&samples, sr, dest)?;
        Ok((dur * 100.0).round() / 100.0)
    }

    pub fn cancel(&self) {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.lock().send(RecCmd::Stop(reply_tx));
        let _ = reply_rx.recv();
        self.shared.samples.lock().clear();
    }
}

fn start_cpal_stream(shared: Arc<SharedRecState>) -> Result<(Stream, String, u32), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "未检测到可用的麦克风输入设备".to_string())?;
    let dev_name = device.name().unwrap_or_else(|_| "默认麦克风".to_string());
    let config = device
        .default_input_config()
        .map_err(|e| format!("无法获取麦克风采集配置（请确认系统已授予麦克风权限）: {e}"))?;

    let channels = config.channels().max(1) as usize;
    let sample_rate = config.sample_rate().0;
    *shared.sample_rate.lock() = sample_rate;
    *shared.device_name.lock() = dev_name.clone();

    let err_fn = |err| {
        eprintln!("audio input stream error: {err}");
    };

    let s_cb = Arc::clone(&shared);
    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _| {
                let mono = mix_to_mono_f32(data, channels);
                s_cb.push_mono_chunk(&mono);
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _| {
                let mono = mix_to_mono_i16(data, channels);
                s_cb.push_mono_chunk(&mono);
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            &config.into(),
            move |data: &[u16], _| {
                let mono = mix_to_mono_u16(data, channels);
                s_cb.push_mono_chunk(&mono);
            },
            err_fn,
            None,
        ),
        other => {
            return Err(format!("不支持的麦克风采样格式: {other:?}"));
        }
    }
    .map_err(|e| format!("打开麦克风输入流失败: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("启动麦克风采集失败: {e}"))?;

    Ok((stream, dev_name, sample_rate))
}

fn mix_to_mono_f32(data: &[f32], ch: usize) -> Vec<f32> {
    if ch <= 1 {
        return data.to_vec();
    }
    let frames = data.len() / ch;
    let mut out = Vec::with_capacity(frames);
    let inv = 1.0 / ch as f32;
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..ch {
            acc += data[f * ch + c];
        }
        out.push(acc * inv);
    }
    out
}

fn mix_to_mono_i16(data: &[i16], ch: usize) -> Vec<f32> {
    let frames = data.len() / ch.max(1);
    let mut out = Vec::with_capacity(frames);
    let inv = 1.0 / (ch.max(1) as f32 * 32768.0);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..ch.max(1) {
            acc += data[f * ch + c] as f32;
        }
        out.push(acc * inv);
    }
    out
}

fn mix_to_mono_u16(data: &[u16], ch: usize) -> Vec<f32> {
    let frames = data.len() / ch.max(1);
    let mut out = Vec::with_capacity(frames);
    let inv = 1.0 / (ch.max(1) as f32 * 32768.0);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..ch.max(1) {
            acc += data[f * ch + c] as f32 - 32768.0;
        }
        out.push(acc * inv);
    }
    out
}

fn resample_linear_16k(samples: &[f32], src_rate: u32) -> Vec<f32> {
    if src_rate == 16000 || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = src_rate as f64 / 16000.0;
    let out_len = ((samples.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = samples.get(idx).copied().unwrap_or(0.0);
        let s1 = samples.get(idx + 1).copied().unwrap_or(s0);
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

fn write_wav_16k_mono(samples: &[f32], src_rate: u32, dest: &Path) -> Result<u64, String> {
    let resampled = resample_linear_16k(samples, src_rate);
    let data_len = (resampled.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_len);

    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp: PathBuf = dest.with_extension("wav.tmp");
    let mut f = File::create(&tmp).map_err(|e| format!("创建 WAV 文件失败: {e}"))?;

    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    header[22..24].copy_from_slice(&1u16.to_le_bytes()); // Mono
    header[24..28].copy_from_slice(&16000u32.to_le_bytes());
    header[28..32].copy_from_slice(&(16000u32 * 2).to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_len.to_le_bytes());
    f.write_all(&header).map_err(|e| e.to_string())?;

    let mut pcm_bytes = Vec::with_capacity(resampled.len() * 2);
    for s in resampled {
        let clamped = s.clamp(-1.0, 1.0);
        let v = (clamped * 32767.0).round() as i16;
        pcm_bytes.extend_from_slice(&v.to_le_bytes());
    }
    f.write_all(&pcm_bytes).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, dest).map_err(|e| format!("保存 WAV 文件失败: {e}"))?;
    Ok(44 + pcm_bytes.len() as u64)
}
