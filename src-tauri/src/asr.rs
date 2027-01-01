use futures_util::StreamExt;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub size_label: String,
    pub desc: String,
    pub recommended: bool,
    pub mirror_url: String,
    pub official_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatusItem {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub size_label: String,
    pub desc: String,
    pub recommended: bool,
    pub installed: bool,
    pub local_path: String,
    pub actual_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DownloadProgress {
    pub active: bool,
    pub model_id: String,
    pub filename: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub speed_bps: u64,
    pub stage: String, // "idle" | "connecting" | "downloading" | "done" | "error" | "cancelled"
    pub error: String,
    pub installed_path: String,
}

pub struct DownloadManager {
    pub progress: RwLock<DownloadProgress>,
    pub cancel_flag: AtomicBool,
}

impl DownloadManager {
    pub fn new() -> Self {
        Self {
            progress: RwLock::new(DownloadProgress {
                stage: "idle".to_string(),
                ..Default::default()
            }),
            cancel_flag: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> DownloadProgress {
        self.progress.read().clone()
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

pub fn catalog() -> Vec<ModelSpec> {
    let entries = [
        (
            "small",
            "Small 平衡推荐",
            "ggml-small.bin",
            "约 466 MB",
            "中文识别准确率高、体积适中，macOS 与 Windows 通用首选",
            true,
        ),
        (
            "large-v3-turbo-q5_0",
            "Large-v3-Turbo 旗舰高精度",
            "ggml-large-v3-turbo-q5_0.bin",
            "约 574 MB",
            "接近大满贯中文精度，Apple Silicon Metal 极速推理",
            false,
        ),
        (
            "base",
            "Base 轻量极速",
            "ggml-base.bin",
            "约 142 MB",
            "体积最小、下载最快，适合低配 CPU 快速体验",
            false,
        ),
    ];

    entries
        .into_iter()
        .map(|(id, name, filename, size_label, desc, recommended)| ModelSpec {
            id: id.to_string(),
            name: name.to_string(),
            filename: filename.to_string(),
            size_label: size_label.to_string(),
            desc: desc.to_string(),
            recommended,
            mirror_url: format!("https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/{filename}"),
            official_url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{filename}"),
        })
        .collect()
}

pub fn models_dir(data_dir: &Path) -> PathBuf {
    let d = data_dir.join("models");
    let _ = fs::create_dir_all(&d);
    d
}

fn search_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs_vec = vec![models_dir(data_dir)];
    if let Some(home) = dirs::home_dir() {
        dirs_vec.push(home.join(".cache").join("whisper"));
        dirs_vec.push(home.join(".local").join("share").join("whisper"));
        dirs_vec.push(home.join("Downloads"));
    }
    if let Some(cache) = dirs::cache_dir() {
        dirs_vec.push(cache.join("whisper"));
    }
    dirs_vec
}

fn find_model_file(data_dir: &Path, filename: &str) -> Option<(PathBuf, u64)> {
    for dir in search_dirs(data_dir) {
        let p = dir.join(filename);
        if p.is_file() {
            if let Ok(md) = fs::metadata(&p) {
                if md.len() > 30 * 1024 * 1024 {
                    return Some((p, md.len()));
                }
            }
        }
    }
    None
}

/// 扫描本地可用模型（包括内置 3 档模型 + 本机目录中其他任意 ggml-*.bin 模型）
pub fn scan_models(data_dir: &Path, selected_path: &str) -> Value {
    let mut items: Vec<ModelStatusItem> = Vec::new();
    let mut seen_paths: Vec<PathBuf> = Vec::new();

    for spec in catalog() {
        if let Some((p, sz)) = find_model_file(data_dir, &spec.filename) {
            seen_paths.push(p.clone());
            items.push(ModelStatusItem {
                id: spec.id,
                name: spec.name,
                filename: spec.filename,
                size_label: spec.size_label,
                desc: spec.desc,
                recommended: spec.recommended,
                installed: true,
                local_path: p.to_string_lossy().to_string(),
                actual_size_bytes: sz,
            });
        } else {
            items.push(ModelStatusItem {
                id: spec.id,
                name: spec.name,
                filename: spec.filename,
                size_label: spec.size_label,
                desc: spec.desc,
                recommended: spec.recommended,
                installed: false,
                local_path: String::new(),
                actual_size_bytes: 0,
            });
        }
    }

    // 额外扫描用户机器上可能已有的其他 ggml-*.bin（如 ggml-large-v3-turbo.bin / ggml-medium.bin）
    let mut extra_local: Vec<ModelStatusItem> = Vec::new();
    for dir in search_dirs(data_dir) {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() || seen_paths.contains(&p) {
                    continue;
                }
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let lower = fname.to_ascii_lowercase();
                if lower.starts_with("ggml") && lower.ends_with(".bin") {
                    if let Ok(md) = fs::metadata(&p) {
                        if md.len() > 30 * 1024 * 1024 {
                            seen_paths.push(p.clone());
                            let mb = md.len() / (1024 * 1024);
                            extra_local.push(ModelStatusItem {
                                id: format!("local-{}", fname),
                                name: format!("本机已有 · {fname}"),
                                filename: fname.to_string(),
                                size_label: format!("{mb} MB"),
                                desc: format!("自动检索自 {}", dir.to_string_lossy()),
                                recommended: false,
                                installed: true,
                                local_path: p.to_string_lossy().to_string(),
                                actual_size_bytes: md.len(),
                            });
                        }
                    }
                }
            }
        }
    }

    // 把额外发现的本机模型放前面方便用户直接使用
    let mut all_models = extra_local;
    all_models.extend(items);

    let effective_selected = if !selected_path.trim().is_empty() && Path::new(selected_path.trim()).is_file() {
        selected_path.trim().to_string()
    } else {
        all_models
            .iter()
            .find(|m| m.installed)
            .map(|m| m.local_path.clone())
            .unwrap_or_default()
    };

    let has_any_local = !effective_selected.is_empty();

    json!({
        "has_local_model": has_any_local,
        "selected_model_path": effective_selected,
        "models_dir": models_dir(data_dir).to_string_lossy(),
        "models": all_models,
    })
}

/// 异步流式下载指定模型（优先国内高速镜像，失败自动切换 HuggingFace 官方源）
pub async fn download_model(
    data_dir: PathBuf,
    model_id: String,
    mgr: Arc<DownloadManager>,
    on_complete: Box<dyn FnOnce(String) + Send>,
) -> Result<(), String> {
    let spec = catalog()
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("未知的模型 ID: {model_id}"))?;

    // 如果已经在下载，避免重复启动
    {
        let p = mgr.progress.read();
        if p.active {
            return Err("当前已有模型正在下载中".to_string());
        }
    }

    mgr.cancel_flag.store(false, Ordering::SeqCst);
    {
        let mut p = mgr.progress.write();
        *p = DownloadProgress {
            active: true,
            model_id: spec.id.clone(),
            filename: spec.filename.clone(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            speed_bps: 0,
            stage: "connecting".to_string(),
            error: String::new(),
            installed_path: String::new(),
        };
    }

    let target_dir = models_dir(&data_dir);
    let final_path = target_dir.join(&spec.filename);
    let part_path = target_dir.join(format!("{}.part", spec.filename));

    let urls = vec![spec.mirror_url.clone(), spec.official_url.clone()];
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;

    let mut last_err = String::new();
    for url in urls {
        if mgr.cancel_flag.load(Ordering::SeqCst) {
            let mut p = mgr.progress.write();
            p.active = false;
            p.stage = "cancelled".to_string();
            return Ok(());
        }

        let resp = match client
            .get(&url)
            .header("User-Agent", "VoiceStyleStudio/1.2")
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                last_err = format!("下载源返回状态 {}", r.status());
                continue;
            }
            Err(e) => {
                last_err = format!("连接下载源失败: {e}");
                continue;
            }
        };

        let total = resp.content_length().unwrap_or(0);
        {
            let mut p = mgr.progress.write();
            p.total_bytes = total;
            p.stage = "downloading".to_string();
        }

        let mut file = match File::create(&part_path) {
            Ok(f) => f,
            Err(e) => {
                last_err = format!("创建本地模型文件失败: {e}");
                break;
            }
        };

        let mut stream = resp.bytes_stream();
        let mut downloaded: u64 = 0;
        let started = Instant::now();
        let mut stream_ok = true;

        while let Some(chunk_res) = stream.next().await {
            if mgr.cancel_flag.load(Ordering::SeqCst) {
                drop(file);
                let _ = fs::remove_file(&part_path);
                let mut p = mgr.progress.write();
                p.active = false;
                p.stage = "cancelled".to_string();
                return Ok(());
            }
            match chunk_res {
                Ok(chunk) => {
                    if let Err(e) = file.write_all(&chunk) {
                        last_err = format!("写入磁盘失败: {e}");
                        stream_ok = false;
                        break;
                    }
                    downloaded += chunk.len() as u64;
                    let elapsed = started.elapsed().as_secs_f64().max(0.1);
                    let speed = (downloaded as f64 / elapsed) as u64;
                    let pct = if total > 0 {
                        ((downloaded as f64 / total as f64) * 1000.0).round() / 10.0
                    } else {
                        0.0
                    };
                    let mut p = mgr.progress.write();
                    p.downloaded_bytes = downloaded;
                    p.total_bytes = total;
                    p.percent = pct.min(100.0);
                    p.speed_bps = speed;
                }
                Err(e) => {
                    last_err = format!("下载流中断: {e}");
                    stream_ok = false;
                    break;
                }
            }
        }

        let _ = file.flush();
        drop(file);

        if stream_ok && downloaded > 20 * 1024 * 1024 {
            if let Err(e) = fs::rename(&part_path, &final_path) {
                last_err = format!("保存模型文件失败: {e}");
                let _ = fs::remove_file(&part_path);
                break;
            }
            let path_str = final_path.to_string_lossy().to_string();
            {
                let mut p = mgr.progress.write();
                p.active = false;
                p.percent = 100.0;
                p.stage = "done".to_string();
                p.installed_path = path_str.clone();
            }
            on_complete(path_str);
            return Ok(());
        } else {
            let _ = fs::remove_file(&part_path);
        }
    }

    let mut p = mgr.progress.write();
    p.active = false;
    p.stage = "error".to_string();
    p.error = if last_err.is_empty() {
        "模型下载失败，请检查网络连接后重试".to_string()
    } else {
        last_err.clone()
    };
    Err(last_err)
}

/// 纯 Rust 解析标准 PCM16 WAV（支持任意 RIFF chunk 顺序），输出归一化 f32 样本。
pub fn read_wav_as_f32(wav_path: &Path) -> Result<(Vec<f32>, u32, u16), String> {
    let mut file = File::open(wav_path).map_err(|e| format!("无法打开 WAV 音频: {e}"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;

    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("音频文件不是标准 WAV 格式".to_string());
    }

    let mut pos = 12usize;
    let mut sample_rate: u32 = 16000;
    let mut channels: u16 = 1;
    let mut bits_per_sample: u16 = 16;
    let mut audio_format: u16 = 1;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let end = (pos + chunk_size).min(bytes.len());
        if chunk_id == b"fmt " && end - pos >= 16 {
            audio_format = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[pos..end]);
            break;
        }
        pos = end + (chunk_size % 2);
    }

    let raw = data_slice.ok_or("WAV 文件缺少音频数据段")?;
    let mut samples: Vec<f32> = Vec::new();
    let ch = channels.max(1) as usize;

    if audio_format == 1 && bits_per_sample == 16 {
        let frame_bytes = 2 * ch;
        let frames = raw.len() / frame_bytes;
        samples.reserve(frames);
        for i in 0..frames {
            let mut acc = 0.0f32;
            for c in 0..ch {
                let off = i * frame_bytes + c * 2;
                let s = i16::from_le_bytes([raw[off], raw[off + 1]]);
                acc += s as f32 / 32768.0;
            }
            samples.push(acc / ch as f32);
        }
    } else if audio_format == 3 && bits_per_sample == 32 {
        let frame_bytes = 4 * ch;
        let frames = raw.len() / frame_bytes;
        samples.reserve(frames);
        for i in 0..frames {
            let mut acc = 0.0f32;
            for c in 0..ch {
                let off = i * frame_bytes + c * 4;
                let s = f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                acc += s;
            }
            samples.push(acc / ch as f32);
        }
    } else {
        return Err(format!("不支持的 WAV 编码格式 (fmt={audio_format}, bits={bits_per_sample})"));
    }

    // 若采样率不是 16000，简单线性重采样至 16000Hz
    if sample_rate != 16000 && !samples.is_empty() {
        let ratio = sample_rate as f64 / 16000.0;
        let new_len = ((samples.len() as f64) / ratio).round() as usize;
        let mut resampled = Vec::with_capacity(new_len);
        for i in 0..new_len {
            let src_pos = i as f64 * ratio;
            let idx = (src_pos.floor() as usize).min(samples.len() - 1);
            let next = (idx + 1).min(samples.len() - 1);
            let frac = (src_pos - idx as f64) as f32;
            resampled.push(samples[idx] * (1.0 - frac) + samples[next] * frac);
        }
        return Ok((resampled, 16000, 1));
    }

    Ok((samples, sample_rate, 1))
}

pub struct TranscribeOutput {
    pub full_text: String,
    pub segments_json: String,
    pub elapsed_seconds: f64,
    pub duration_seconds: f64,
}

/// 纯 Rust 原生调用 whisper-rs (whisper.cpp) 离线转写 16kHz PCM WAV。
pub fn transcribe_wav(
    model_path: &Path,
    wav_path: &Path,
    initial_prompt: &str,
) -> Result<TranscribeOutput, String> {
    if !model_path.is_file() {
        return Err("尚未安装本地离线语音模型，请先在「通用 → 本地语音识别模型」中下载或选择模型".to_string());
    }

    let started = Instant::now();
    let (samples, sr, _) = read_wav_as_f32(wav_path)?;
    if samples.is_empty() {
        return Err("音频内容为空，无法转写".to_string());
    }
    let duration_seconds = ((samples.len() as f64 / sr.max(1) as f64) * 100.0).round() / 100.0;

    let ctx_params = WhisperContextParameters::default();
    let ctx = WhisperContext::new_with_params(
        model_path.to_string_lossy().as_ref(),
        ctx_params,
    )
    .map_err(|e| format!("加载 Whisper 本地模型失败: {e}"))?;

    let mut state = ctx
        .create_state()
        .map_err(|e| format!("初始化 Whisper 推理上下文失败: {e}"))?;

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8) as i32)
        .unwrap_or(4);
    params.set_n_threads(threads);
    params.set_language(Some("zh"));
    params.set_translate(false);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    if !initial_prompt.trim().is_empty() {
        params.set_initial_prompt(initial_prompt.trim());
    }

    state
        .full(params, &samples)
        .map_err(|e| format!("Whisper 离线推理失败: {e}"))?;

    let num_segs = state.full_n_segments();
    let mut segs: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();

    for i in 0..num_segs {
        if let Some(seg) = state.get_segment(i) {
            let text = seg.to_str_lossy().unwrap_or_default().trim().to_string();
            if text.is_empty() {
                continue;
            }
            let start = (seg.start_timestamp() as f64 / 100.0 * 100.0).round() / 100.0;
            let end = (seg.end_timestamp() as f64 / 100.0 * 100.0).round() / 100.0;
            segs.push(json!({
                "id": segs.len(),
                "start": start,
                "end": end,
                "text": text,
            }));
            lines.push(text);
        }
    }

    let full_text = lines.join("\n");
    let segments_json = serde_json::to_string(&segs).unwrap_or_else(|_| "[]".to_string());
    let elapsed_seconds = (started.elapsed().as_secs_f64() * 100.0).round() / 100.0;

    Ok(TranscribeOutput {
        full_text,
        segments_json,
        elapsed_seconds,
        duration_seconds,
    })
}
