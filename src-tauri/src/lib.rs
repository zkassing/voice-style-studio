mod analyzer;
mod asr;
mod db;
mod recorder;
mod updater;

use asr::DownloadManager;
use base64::Engine;
use chrono::Local;
use db::{Database, DraftRecord, QuoteItem, SessionRecord};
use recorder::NativeRecorder;
use updater::UpdateManager;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tauri::{Manager, State, Theme};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[cfg(target_os = "macos")]
use tauri::menu::{Menu, PredefinedMenuItem, Submenu};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const GITHUB_REPO: &str = "zkassing/voice-style-studio";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderConfig {
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub target_minutes: u32,
    pub auto_sync_rule_file: bool,
    pub initial_prompt: String,
    pub custom_notes: String,
    pub deepseek_api_key: String,
    pub deepseek_base_url: String,
    pub deepseek_model: String,
    #[serde(default = "default_api_provider")]
    pub api_provider: String, // "deepseek" | "openai" | "qwen" | "moonshot" | "zhipu" | "siliconflow" | "custom"
    #[serde(default)]
    pub provider_configs: HashMap<String, ProviderConfig>,
    pub rule_export_path: String,
    #[serde(default = "default_profile_name")]
    pub profile_name: String,
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String, // "system" | "light" | "dark"
    #[serde(default = "default_training_scene")]
    pub training_scene: String, // "general" | "student" | "workplace" | "creator"
    #[serde(default)]
    pub asr_model_path: String,
}

fn default_api_provider() -> String {
    "deepseek".to_string()
}

fn provider_official_base(provider: &str) -> Option<&'static str> {
    match provider {
        "deepseek" => Some("https://api.deepseek.com"),
        "openai" => Some("https://api.openai.com/v1"),
        "qwen" => Some("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "moonshot" => Some("https://api.moonshot.cn/v1"),
        "zhipu" => Some("https://open.bigmodel.cn/api/paas/v4"),
        "siliconflow" => Some("https://api.siliconflow.cn/v1"),
        _ => None,
    }
}

fn default_profile_name() -> String {
    "我的表达档案".to_string()
}

fn default_theme_mode() -> String {
    "system".to_string()
}

fn default_training_scene() -> String {
    "general".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target_minutes: 5,
            auto_sync_rule_file: true,
            initial_prompt: "这是一段中文口语表达训练录音，请使用简体中文和自然口语标点，准确识别常见专有名词与中英混用词汇。".to_string(),
            custom_notes: String::new(),
            deepseek_api_key: std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
            deepseek_base_url: "https://api.deepseek.com".to_string(),
            deepseek_model: "deepseek-chat".to_string(),
            api_provider: default_api_provider(),
            provider_configs: HashMap::new(),
            rule_export_path: default_rule_export_path(),
            profile_name: default_profile_name(),
            theme_mode: default_theme_mode(),
            training_scene: default_training_scene(),
            asr_model_path: String::new(),
        }
    }
}

fn default_rule_export_path() -> String {
    #[cfg(target_os = "macos")]
    {
        let mac_workspace = PathBuf::from("/Users/zyk/Desktop/自媒体/文案规则/我的个人口播风格档案.md");
        if mac_workspace.parent().map(|p| p.exists()).unwrap_or(false) {
            return mac_workspace.to_string_lossy().to_string();
        }
    }
    dirs::document_dir()
        .or_else(dirs::desktop_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("我的个人表达档案.md")
        .to_string_lossy()
        .to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicCard {
    pub kind: String,
    pub title: String,
    pub prompts: Vec<String>,
    pub source: String,
    #[serde(default)]
    pub notice: String,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub db: Arc<Database>,
    pub downloader: Arc<DownloadManager>,
    pub updater: Arc<UpdateManager>,
    pub recorder: Arc<NativeRecorder>,
    pub audio_port: u16,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn vss_mic_auth_status() -> i32;
    fn vss_mic_request_access() -> i32;
}

#[cfg(target_os = "windows")]
fn read_win_reg_sz(key_path: &str, value_name: &str) -> Option<String> {
    let out = make_cmd("reg")
        .args(["query", key_path, "/v", value_name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if line.contains("REG_SZ") {
            if let Some(idx) = line.find("REG_SZ") {
                return Some(line[idx + 6..].trim().to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_mic_privacy_allowed() -> bool {
    let global_val = read_win_reg_sz(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone",
        "Value",
    );
    if global_val.as_deref().map(|s| s.eq_ignore_ascii_case("Deny")).unwrap_or(false) {
        return false;
    }
    let desktop_val = read_win_reg_sz(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged",
        "Value",
    );
    if desktop_val.as_deref().map(|s| s.eq_ignore_ascii_case("Deny")).unwrap_or(false) {
        return false;
    }
    true
}

fn native_mic_status() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        match unsafe { vss_mic_auth_status() } {
            3 => "granted",
            2 => "denied",
            1 => "restricted",
            _ => "prompt",
        }
    }
    #[cfg(target_os = "windows")]
    {
        if !windows_mic_privacy_allowed() {
            return "denied";
        }
        if NativeRecorder::has_input_device() {
            "granted"
        } else {
            "denied"
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if NativeRecorder::has_input_device() {
            "granted"
        } else {
            "denied"
        }
    }
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

fn make_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("PATH", enhanced_path());
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn enhanced_path() -> String {
    let base = std::env::var("PATH").unwrap_or_default();
    #[cfg(target_os = "windows")]
    {
        base
    }
    #[cfg(not(target_os = "windows"))]
    {
        let home = dirs::home_dir()
            .map(|h| h.to_string_lossy().to_string())
            .unwrap_or_default();
        format!("{home}/bin:/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:{base}")
    }
}

fn find_bin(name: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("{name}.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        for c in [
            format!("/usr/local/bin/{name}"),
            format!("/opt/homebrew/bin/{name}"),
            format!("/usr/bin/{name}"),
        ] {
            if Path::new(&c).exists() {
                return c;
            }
        }
        name.to_string()
    }
}

fn resolve_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let workspace_data = PathBuf::from("/Users/zyk/Desktop/自媒体/口播风格训练台/data");
        if workspace_data.parent().map(|p| p.exists()).unwrap_or(false) {
            let _ = fs::create_dir_all(&workspace_data);
            return workspace_data;
        }
    }
    let dir = dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VoiceStyleStudio")
        .join("data");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn load_settings_inner(db: &Database) -> Settings {
    if let Some(raw) = db.get_kv("settings") {
        if let Ok(mut s) = serde_json::from_str::<Settings>(&raw) {
            if s.deepseek_base_url.trim().is_empty() {
                s.deepseek_base_url = "https://api.deepseek.com".to_string();
            }
            if s.deepseek_model.trim().is_empty() {
                s.deepseek_model = "deepseek-chat".to_string();
            }
            if !matches!(
                s.api_provider.as_str(),
                "deepseek" | "openai" | "qwen" | "moonshot" | "zhipu" | "siliconflow" | "custom"
            ) {
                s.api_provider = "deepseek".to_string();
            }
            // Migrate legacy single-provider settings into provider_configs seamlessly
            if s.provider_configs.is_empty() && !s.deepseek_api_key.trim().is_empty() {
                s.provider_configs.insert(
                    s.api_provider.clone(),
                    ProviderConfig {
                        api_key: s.deepseek_api_key.clone(),
                        base_url: s.deepseek_base_url.clone(),
                        model: s.deepseek_model.clone(),
                    },
                );
            }
            if s.rule_export_path.trim().is_empty() {
                s.rule_export_path = default_rule_export_path();
            }
            if s.profile_name.trim().is_empty() {
                s.profile_name = default_profile_name();
            }
            if !matches!(s.theme_mode.as_str(), "system" | "light" | "dark") {
                s.theme_mode = "system".to_string();
            }
            if !matches!(s.training_scene.as_str(), "general" | "student" | "workplace" | "creator") {
                s.training_scene = "general".to_string();
            }
            return s;
        }
    }
    Settings::default()
}

fn save_settings_inner(db: &Database, s: &Settings) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    db.set_kv("settings", &raw)
}

fn apply_native_window_theme(window: &tauri::WebviewWindow, mode: &str) {
    let theme = match mode {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None, // follow OS
    };
    let _ = window.set_theme(theme);
}

fn compute_style_profile(db: &Database, export_path: Option<&str>) -> Result<Value, String> {
    let sessions = db.list_sessions()?;
    let settings = load_settings_inner(db);
    let ai_profile = db.get_kv("ai_style_profile").unwrap_or_default();
    let (analysis, md) = analyzer::analyze_and_render(
        &sessions,
        &settings.custom_notes,
        &ai_profile,
        settings.target_minutes,
    );

    if let Some(ep) = export_path {
        if !ep.trim().is_empty() {
            let p = PathBuf::from(ep.trim());
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let tmp = p.with_extension("md.tmp");
            fs::write(&tmp, &md).map_err(|e| format!("写入表达档案失败: {e}"))?;
            fs::rename(&tmp, &p).map_err(|e| format!("保存表达档案失败: {e}"))?;
        }
    }

    Ok(json!({
        "analysis": analysis,
        "markdown": md,
        "ai_profile": ai_profile,
        "rule_export_path": settings.rule_export_path,
        "rule_file_exists": Path::new(&settings.rule_export_path).exists(),
    }))
}

fn ensure_wav_16k(raw_audio: &Path, wav_path: &Path) -> Result<PathBuf, String> {
    // 如果前端已经编码成标准 WAV，直接由纯 Rust 读取（零 ffmpeg 依赖！）
    if raw_audio
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
    {
        return Ok(raw_audio.to_path_buf());
    }
    if wav_path.is_file() {
        return Ok(wav_path.to_path_buf());
    }
    // 兜底：遇到旧录音或浏览器无法解码的格式，尝试调用系统 ffmpeg 转换
    let ff = make_cmd(&find_bin("ffmpeg"))
        .args(["-y", "-i"])
        .arg(raw_audio)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(wav_path)
        .output();
    match ff {
        Ok(o) if o.status.success() => Ok(wav_path.to_path_buf()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            let tail: String = err.chars().rev().take(240).collect::<String>().chars().rev().collect();
            Err(format!("音频转码失败（可重新录音或导入标准 WAV/MP3/M4A）: {tail}"))
        }
        Err(_) => Err("该格式需要 ffmpeg 转码，请导入 WAV/MP3/M4A 或在本机安装 ffmpeg".to_string()),
    }
}

fn resolve_active_model_path(data_dir: &Path, settings: &Settings) -> Option<PathBuf> {
    if !settings.asr_model_path.trim().is_empty() {
        let p = PathBuf::from(settings.asr_model_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let scan = asr::scan_models(data_dir, &settings.asr_model_path);
    let sel = scan["selected_model_path"].as_str().unwrap_or("");
    if !sel.is_empty() && Path::new(sel).is_file() {
        return Some(PathBuf::from(sel));
    }
    None
}

fn spawn_transcription(data_dir: PathBuf, db: Arc<Database>, session_id: String) {
    std::thread::spawn(move || {
        let Ok(Some(meta)) = db.get_session(&session_id) else {
            return;
        };
        let sdir = data_dir.join("sessions").join(&session_id);
        let raw_audio = sdir.join(&meta.audio_file);
        let wav_path = sdir.join("audio_16k.wav");

        let settings = load_settings_inner(&db);
        let Some(model_path) = resolve_active_model_path(&data_dir, &settings) else {
            let _ = db.update_session_status(
                &session_id,
                "error",
                "尚未下载离线语音包，请前往左侧「通用 → 离线语音转写」一键下载后点击「重转」。",
                None,
            );
            return;
        };

        let _ = db.update_session_status(&session_id, "converting", "", None);
        let effective_wav = match ensure_wav_16k(&raw_audio, &wav_path) {
            Ok(p) => p,
            Err(e) => {
                let _ = db.update_session_status(&session_id, "error", &e, None);
                return;
            }
        };

        let _ = db.update_session_status(&session_id, "transcribing", "", None);
        match asr::transcribe_wav(&model_path, &effective_wav, &settings.initial_prompt) {
            Ok(out) => {
                if out.duration_seconds > 0.0 && meta.duration_seconds <= 0.0 {
                    let _ = db.update_session_status(&session_id, "transcribing", "", Some(out.duration_seconds));
                }
                let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
                let _ = db.save_transcription_result(
                    &session_id,
                    &out.full_text,
                    &out.segments_json,
                    Some(out.elapsed_seconds),
                    &now,
                );
                if settings.auto_sync_rule_file {
                    let _ = compute_style_profile(&db, Some(&settings.rule_export_path));
                }
            }
            Err(e) => {
                let _ = db.update_session_status(&session_id, "error", &e, None);
            }
        }
    });
}

/* ==================== DEEPSEEK & UPDATES ==================== */

fn has_version_suffix(url: &str) -> bool {
    let b = url.trim().trim_end_matches('/');
    ["/v1", "/v2", "/v3", "/v4", "/v1beta", "/openai"].iter().any(|s| b.ends_with(s))
}

fn build_chat_endpoint(base_url: &str) -> String {
    let b = base_url.trim().trim_end_matches('/');
    if b.ends_with("/chat/completions") {
        b.to_string()
    } else if has_version_suffix(b) {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
    }
}

fn build_models_endpoint(base_url: &str) -> String {
    let b = base_url.trim().trim_end_matches('/');
    let root = b.strip_suffix("/chat/completions").unwrap_or(b).trim_end_matches('/');
    if root.ends_with("/models") {
        root.to_string()
    } else if has_version_suffix(root) {
        format!("{root}/models")
    } else {
        format!("{root}/v1/models")
    }
}

fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end > start {
        serde_json::from_str::<Value>(&trimmed[start..=end]).ok()
    } else {
        None
    }
}

async fn call_deepseek(
    settings: &Settings,
    system_prompt: &str,
    user_prompt: &str,
    temperature: f64,
) -> Result<String, String> {
    if settings.deepseek_api_key.trim().is_empty() {
        return Err("尚未配置 AI 服务 API Key，请先在左侧「AI 配置」中填写".to_string());
    }
    let url = build_chat_endpoint(&settings.deepseek_base_url);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .map_err(|e| e.to_string())?;

    let payload = json!({
        "model": settings.deepseek_model.trim(),
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_prompt}
        ],
        "temperature": temperature
    });

    let resp = client
        .post(&url)
        .bearer_auth(settings.deepseek_api_key.trim())
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("请求 AI 服务失败: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let lower = text.to_ascii_lowercase();
        let is_official = settings.deepseek_base_url.to_ascii_lowercase().contains("api.deepseek.com");
        let is_model_err = lower.contains("model") && (lower.contains("not exist") || lower.contains("not found") || lower.contains("invalid"));
        if is_official && is_model_err && settings.deepseek_model.trim() != "deepseek-chat" {
            let fallback_payload = json!({
                "model": "deepseek-chat",
                "messages": [
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": user_prompt}
                ],
                "temperature": temperature
            });
            let fb_resp = client
                .post(&url)
                .bearer_auth(settings.deepseek_api_key.trim())
                .json(&fallback_payload)
                .send()
                .await
                .map_err(|e| format!("请求失败: {e}"))?;
            let fb_status = fb_resp.status();
            let fb_text = fb_resp.text().await.map_err(|e| e.to_string())?;
            if fb_status.is_success() {
                let v: Value = serde_json::from_str(&fb_text).map_err(|e| format!("解析响应失败: {e}"))?;
                return v["choices"][0]["message"]["content"]
                    .as_str()
                    .map(|s| s.to_string())
                    .ok_or_else(|| "AI 服务返回内容为空".to_string());
            }
        }
        return Err(format!("AI 接口返回 {status}: {}", text.chars().take(240).collect::<String>()));
    }

    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析响应失败: {e}"))?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "AI 服务返回内容为空".to_string())
}

fn parse_semver(tag: &str) -> (u64, u64, u64) {
    let clean = tag.trim().trim_start_matches('v').trim_start_matches('V');
    let clean = clean.split('-').next().unwrap_or(clean);
    let mut parts = clean.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/* ==================== SYSTEM APPEARANCE (MACOS & WINDOWS) ==================== */

#[cfg(target_os = "macos")]
fn read_mac_default(domain: &str, key: &str) -> Option<String> {
    let out = Command::new("/usr/bin/defaults").args(["read", domain, key]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "windows")]
fn read_win_reg_dword(key_path: &str, value_name: &str) -> Option<u32> {
    let out = make_cmd("reg")
        .args(["query", key_path, "/v", value_name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for token in text.split_whitespace() {
        if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
            if let Ok(v) = u32::from_str_radix(hex, 16) {
                return Some(v);
            }
        }
    }
    None
}

#[tauri::command]
fn get_system_appearance() -> Value {
    #[cfg(target_os = "macos")]
    {
        let glass_tint_amount = read_mac_default("-g", "NSGlassTintAmount")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.25)
            .clamp(0.0, 1.0);
        let reduce_transparency = read_mac_default("com.apple.universalaccess", "reduceTransparency")
            .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let increase_contrast = read_mac_default("com.apple.universalaccess", "increaseContrast")
            .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let accent_code = read_mac_default("-g", "AppleAccentColor").and_then(|s| s.parse::<i32>().ok());
        return json!({
            "platform": "macos",
            "glass_tint_amount": glass_tint_amount,
            "reduce_transparency": reduce_transparency,
            "increase_contrast": increase_contrast,
            "accent_code": accent_code,
            "accent_hex": Value::Null,
        });
    }

    #[cfg(target_os = "windows")]
    {
        let enable_transparency = read_win_reg_dword(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "EnableTransparency",
        )
        .map(|v| v != 0)
        .unwrap_or(true);
        let accent_hex = read_win_reg_dword(r"HKCU\Software\Microsoft\Windows\DWM", "AccentColor")
            .map(|abgr| {
                let r = abgr & 0xff;
                let g = (abgr >> 8) & 0xff;
                let b = (abgr >> 16) & 0xff;
                format!("#{r:02x}{g:02x}{b:02x}")
            });
        return json!({
            "platform": "windows",
            "glass_tint_amount": 0.25,
            "reduce_transparency": !enable_transparency,
            "increase_contrast": false,
            "accent_code": Value::Null,
            "accent_hex": accent_hex,
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        json!({
            "platform": "linux",
            "glass_tint_amount": 0.35,
            "reduce_transparency": false,
            "increase_contrast": false,
            "accent_code": Value::Null,
            "accent_hex": Value::Null,
        })
    }
}

/* ==================== TAURI COMMANDS ==================== */

fn can_write_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".vss_perm_probe");
    match fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn check_system_permissions_inner(data_dir: &Path, settings: &Settings) -> Value {
    let data_writable = can_write_dir(data_dir);
    let export_parent = Path::new(settings.rule_export_path.trim())
        .parent()
        .unwrap_or(data_dir);
    let export_writable = can_write_dir(export_parent);

    let (mic_guide, files_guide) = if cfg!(target_os = "macos") {
        (
            "系统设置 → 隐私与安全性 → 麦克风 → 开启「开口练」",
            "系统设置 → 隐私与安全性 → 文件与文件夹 → 允许访问对应目录",
        )
    } else if cfg!(target_os = "windows") {
        (
            "设置 → 隐私和安全性 → 麦克风 → 开启麦克风访问权限与桌面应用访问",
            "确认当前账户对文档目录拥有写入权限",
        )
    } else {
        (
            "请在系统音频设置中确认麦克风输入已启用",
            "请确认当前用户对数据目录拥有读写权限",
        )
    };

    json!({
        "platform": current_platform(),
        "mic_status": native_mic_status(),
        "has_mic_device": NativeRecorder::has_input_device(),
        "data_dir_writable": data_writable,
        "export_dir_writable": export_writable,
        "export_dir": export_parent.to_string_lossy(),
        "mic_guide": mic_guide,
        "files_guide": files_guide,
    })
}

#[tauri::command]
fn check_system_permissions(state: State<AppState>) -> Value {
    let settings = load_settings_inner(&state.db);
    check_system_permissions_inner(&state.data_dir, &settings)
}

#[tauri::command]
async fn request_microphone_permission(state: State<'_, AppState>) -> Result<Value, String> {
    #[cfg(target_os = "macos")]
    {
        let code = tokio::task::spawn_blocking(|| unsafe { vss_mic_request_access() })
            .await
            .map_err(|e| format!("请求麦克风权限线程异常: {e}"))?;
        let mic_status = match code {
            3 => "granted",
            2 => "denied",
            1 => "restricted",
            _ => "prompt",
        };
        let settings = load_settings_inner(&state.db);
        let mut perm = check_system_permissions_inner(&state.data_dir, &settings);
        perm["mic_status"] = json!(mic_status);
        return Ok(perm);
    }

    #[cfg(not(target_os = "macos"))]
    {
        let probe_ok = tokio::task::spawn_blocking(NativeRecorder::probe_input_stream)
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false);
        let settings = load_settings_inner(&state.db);
        let mut perm = check_system_permissions_inner(&state.data_dir, &settings);
        if !probe_ok {
            perm["mic_status"] = json!("denied");
        }
        Ok(perm)
    }
}

/* ==================== NATIVE RUST RECORDER COMMANDS ==================== */

#[tauri::command]
async fn rec_start(state: State<'_, AppState>) -> Result<Value, String> {
    #[cfg(target_os = "macos")]
    {
        let code = tokio::task::spawn_blocking(|| unsafe { vss_mic_request_access() })
            .await
            .map_err(|e| format!("请求麦克风权限异常: {e}"))?;
        if code != 3 {
            return Err("MACOS_MIC_DENIED".to_string());
        }
    }
    state.recorder.start()
}

#[tauri::command]
fn rec_pause(state: State<AppState>) -> Value {
    state.recorder.set_paused(true)
}

#[tauri::command]
fn rec_resume(state: State<AppState>) -> Value {
    state.recorder.set_paused(false)
}

#[tauri::command]
fn rec_status(state: State<AppState>) -> Value {
    state.recorder.status()
}

#[tauri::command]
fn rec_backup_draft(
    state: State<AppState>,
    draft_id: String,
    topic_title: String,
    category: String,
) -> Result<Value, String> {
    let clean_id: String = draft_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let ddir = state.data_dir.join("drafts").join(&clean_id);
    fs::create_dir_all(&ddir).map_err(|e| e.to_string())?;
    let fname = "recording.wav".to_string();
    let dest = ddir.join(&fname);
    let (dur, size_bytes) = state.recorder.snapshot_to_wav16k(&dest)?;

    state.db.upsert_draft(&DraftRecord {
        draft_id: clean_id,
        filename: fname,
        topic_title,
        category,
        duration_seconds: (dur * 100.0).round() / 100.0,
        size_bytes: size_bytes as i64,
        updated_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
    })?;
    Ok(json!({ "ok": true, "duration_seconds": dur, "size_bytes": size_bytes }))
}

#[tauri::command]
fn rec_cancel(state: State<AppState>, draft_id: Option<String>) -> Result<(), String> {
    state.recorder.cancel();
    if let Some(did) = draft_id {
        if !did.is_empty() {
            let _ = state.db.delete_draft(&did);
            let _ = fs::remove_dir_all(state.data_dir.join("drafts").join(did));
        }
    }
    Ok(())
}

#[tauri::command]
fn rec_finish(
    state: State<AppState>,
    topic_title: String,
    category: String,
    draft_id: Option<String>,
) -> Result<Value, String> {
    let sid = format!("{}_{:06x}", Local::now().format("%Y%m%d_%H%M%S"), rand_suffix());
    let sdir = state.data_dir.join("sessions").join(&sid);
    fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
    let audio_name = "raw.wav".to_string();
    let audio_path = sdir.join(&audio_name);

    let dur = match state.recorder.finish_to_wav16k(&audio_path) {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_dir_all(&sdir);
            return Err(e);
        }
    };

    if let Some(did) = draft_id {
        if !did.is_empty() {
            let _ = state.db.delete_draft(&did);
            let _ = fs::remove_dir_all(state.data_dir.join("drafts").join(did));
        }
    }

    let title = if topic_title.trim().is_empty() {
        "自由表达".to_string()
    } else {
        topic_title.trim().to_string()
    };

    let rec = SessionRecord {
        id: sid.clone(),
        topic_title: title,
        category: if category.trim().is_empty() { "表达".to_string() } else { category.trim().to_string() },
        duration_seconds: dur,
        created_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        audio_file: audio_name,
        status: "queued".to_string(),
        error: String::new(),
        quotes: Vec::new(),
        transcribed_at: None,
        transcript_raw: String::new(),
        transcript_edited: None,
        segments_json: "[]".to_string(),
        transcribe_elapsed: None,
        self_rating: 0,
    };
    let target_min = load_settings_inner(&state.db).target_minutes;
    state.db.insert_session(&rec)?;
    spawn_transcription(state.data_dir.clone(), Arc::clone(&state.db), sid);
    Ok(session_to_json(&rec, target_min, false))
}

#[tauri::command]
fn open_permission_settings(target: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let uri = match target.as_str() {
            "files" => "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
            _ => "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
        };
        Command::new("/usr/bin/open")
            .arg(uri)
            .spawn()
            .map_err(|e| format!("无法打开 macOS 系统设置: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let uri = match target.as_str() {
            "files" => "ms-settings:privacy-broadfilesystemaccess",
            _ => "ms-settings:privacy-microphone",
        };
        make_cmd("cmd")
            .args(["/C", "start", "", uri])
            .spawn()
            .map_err(|e| format!("无法打开 Windows 隐私设置: {e}"))?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = target;
        Err("当前系统请手动前往系统设置开启权限".to_string())
    }
}

#[tauri::command]
fn get_bootstrap(state: State<AppState>) -> Value {
    let settings = load_settings_inner(&state.db);
    let custom_avatar = state.db.get_kv("custom_avatar").unwrap_or_default();
    let onboarding_completed = state.db.get_kv("onboarding_completed").as_deref() == Some("1");
    let asr_scan = asr::scan_models(&state.data_dir, &settings.asr_model_path);
    let permissions = check_system_permissions_inner(&state.data_dir, &settings);

    json!({
        "platform": current_platform(),
        "version": env!("CARGO_PKG_VERSION"),
        "repo": GITHUB_REPO,
        "settings": settings,
        "custom_avatar": custom_avatar,
        "onboarding_completed": onboarding_completed,
        "asr": asr_scan,
        "permissions": permissions,
        "audio_port": state.audio_port,
        "db_path": state.db.db_path.to_string_lossy(),
        "data_dir": state.data_dir.to_string_lossy(),
    })
}

#[tauri::command]
fn complete_onboarding(state: State<AppState>) -> Result<(), String> {
    state.db.set_kv("onboarding_completed", "1")
}

#[tauri::command]
fn set_theme_mode(window: tauri::WebviewWindow, state: State<AppState>, theme_mode: String) -> Result<Settings, String> {
    let mode = match theme_mode.as_str() {
        "light" => "light",
        "dark" => "dark",
        _ => "system",
    };
    let mut s = load_settings_inner(&state.db);
    s.theme_mode = mode.to_string();
    save_settings_inner(&state.db, &s)?;
    apply_native_window_theme(&window, mode);
    Ok(s)
}

#[tauri::command]
fn set_training_scene(state: State<AppState>, scene: String) -> Result<Settings, String> {
    let clean = match scene.as_str() {
        "student" => "student",
        "workplace" => "workplace",
        "creator" => "creator",
        _ => "general",
    };
    let mut s = load_settings_inner(&state.db);
    s.training_scene = clean.to_string();
    save_settings_inner(&state.db, &s)?;
    Ok(s)
}

#[tauri::command]
fn scan_asr_models(state: State<AppState>) -> Value {
    let s = load_settings_inner(&state.db);
    asr::scan_models(&state.data_dir, &s.asr_model_path)
}

#[tauri::command]
fn select_asr_model(state: State<AppState>, model_path: String) -> Result<Value, String> {
    let trimmed = model_path.trim();
    if !Path::new(trimmed).is_file() {
        return Err("所选模型文件不存在".to_string());
    }
    let mut s = load_settings_inner(&state.db);
    s.asr_model_path = trimmed.to_string();
    save_settings_inner(&state.db, &s)?;
    Ok(asr::scan_models(&state.data_dir, &s.asr_model_path))
}

#[tauri::command]
fn download_asr_model(state: State<AppState>, model_id: String) -> Result<Value, String> {
    let data_dir = state.data_dir.clone();
    let mgr = Arc::clone(&state.downloader);
    let db = Arc::clone(&state.db);

    if mgr.snapshot().active {
        return Err("已有模型正在下载中，请稍候".to_string());
    }

    tauri::async_runtime::spawn(async move {
        let db_done = Arc::clone(&db);
        let _ = asr::download_model(
            data_dir,
            model_id,
            mgr,
            Box::new(move |installed_path| {
                let mut s = load_settings_inner(&db_done);
                s.asr_model_path = installed_path;
                let _ = save_settings_inner(&db_done, &s);
            }),
        )
        .await;
    });

    Ok(json!({ "ok": true }))
}

#[tauri::command]
fn get_asr_download_status(state: State<AppState>) -> asr::DownloadProgress {
    state.downloader.snapshot()
}

#[tauri::command]
fn cancel_asr_download(state: State<AppState>) -> Result<(), String> {
    state.downloader.cancel();
    Ok(())
}

#[tauri::command]
fn window_minimize(window: tauri::WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(window: tauri::WebviewWindow) -> Result<bool, String> {
    let is_max = window.is_maximized().unwrap_or(false);
    if is_max {
        window.unmaximize().map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        window.maximize().map_err(|e| e.to_string())?;
        Ok(true)
    }
}

#[tauri::command]
fn window_close(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_settings(window: tauri::WebviewWindow, state: State<AppState>, settings: Settings) -> Result<Settings, String> {
    save_settings_inner(&state.db, &settings)?;
    apply_native_window_theme(&window, &settings.theme_mode);
    Ok(settings)
}

#[tauri::command]
fn set_custom_avatar(state: State<AppState>, data_url: String) -> Result<Value, String> {
    let trimmed = data_url.trim();
    if !trimmed.starts_with("data:image/") {
        return Err("仅支持图片格式（JPG / PNG / WebP）".to_string());
    }
    if trimmed.len() > 2_800_000 {
        return Err("头像图片过大，请选择较小的图片".to_string());
    }
    state.db.set_kv("custom_avatar", trimmed)?;
    Ok(json!({ "ok": true, "custom_avatar": trimmed }))
}

#[tauri::command]
fn reset_custom_avatar(state: State<AppState>) -> Result<Value, String> {
    state.db.delete_kv("custom_avatar")?;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
async fn fetch_provider_models(
    provider: String,
    api_key: String,
    base_url: String,
) -> Result<Value, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("请先填入 API Key，再获取官方模型列表".to_string());
    }
    let effective_base = if provider == "custom" {
        base_url.trim().to_string()
    } else {
        provider_official_base(&provider)
            .map(|s| s.to_string())
            .unwrap_or_else(|| base_url.trim().to_string())
    };
    if effective_base.is_empty() {
        return Err("请先填写 API Base URL".to_string());
    }

    let url = build_models_endpoint(&effective_base);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .bearer_auth(key)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("获取模型列表失败: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "官方接口返回 {status}，请确认 API Key 是否有效（{}）",
            text.chars().take(160).collect::<String>()
        ));
    }

    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析模型列表失败: {e}"))?;
    let mut models: Vec<String> = v["data"]
        .as_array()
        .or_else(|| v["models"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item["id"]
                        .as_str()
                        .or_else(|| item["name"].as_str())
                        .or_else(|| item.as_str())
                        .map(|s| s.trim().to_string())
                })
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    models.sort();
    models.dedup();

    if models.is_empty() {
        return Err("接口返回成功，但未解析到可用模型列表".to_string());
    }

    Ok(json!({
        "ok": true,
        "provider": provider,
        "models": models,
    }))
}

#[tauri::command]
async fn test_deepseek(api_key: String, base_url: String, model: String) -> Result<Value, String> {
    let mut s = Settings::default();
    s.deepseek_api_key = api_key.trim().to_string();
    s.deepseek_base_url = if base_url.trim().is_empty() {
        "https://api.deepseek.com".to_string()
    } else {
        base_url.trim().to_string()
    };
    s.deepseek_model = if model.trim().is_empty() {
        "deepseek-flash".to_string()
    } else {
        model.trim().to_string()
    };
    let reply = call_deepseek(&s, "你是一个连通性测试助手。", "请只回复：连接正常", 0.1).await?;
    Ok(json!({ "ok": true, "reply": reply.trim() }))
}

#[tauri::command]
async fn check_for_updates() -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .header("User-Agent", format!("voice-style-studio/{current}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("检查更新失败（网络请求异常）: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(json!({
            "current_version": current,
            "latest_version": current,
            "has_update": false,
            "release_notes": "",
            "release_url": format!("https://github.com/{GITHUB_REPO}/releases"),
            "download_url": "",
            "status_text": "当前已是最新版本",
        }));
    }

    if !resp.status().is_success() {
        return Err(format!("GitHub 接口返回状态 {}", resp.status()));
    }

    let v: Value = resp.json().await.map_err(|e| format!("解析更新信息失败: {e}"))?;
    let tag = v["tag_name"].as_str().unwrap_or(&current).to_string();
    let latest_clean = tag.trim_start_matches('v').trim_start_matches('V').to_string();
    let has_update = parse_semver(&tag) > parse_semver(&current);
    let release_url = v["html_url"]
        .as_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{GITHUB_REPO}/releases"));
    let release_notes = v["body"].as_str().unwrap_or("").trim().to_string();

    let mut download_url = String::new();
    if let Some(assets) = v["assets"].as_array() {
        for asset in assets {
            let name = asset["name"].as_str().unwrap_or("").to_ascii_lowercase();
            let matched = if cfg!(target_os = "windows") {
                name.ends_with(".exe") || name.ends_with(".msi") || name.contains("windows")
            } else {
                name.ends_with(".dmg") || name.contains("macos") || name.ends_with(".zip")
            };
            if matched {
                if let Some(dl) = asset["browser_download_url"].as_str() {
                    download_url = dl.to_string();
                    break;
                }
            }
        }
    }

    Ok(json!({
        "current_version": current,
        "latest_version": latest_clean,
        "has_update": has_update,
        "release_notes": release_notes,
        "release_url": release_url,
        "download_url": download_url,
        "status_text": if has_update { format!("发现新版本 v{latest_clean}") } else { "当前已是最新版本".to_string() },
    }))
}

#[tauri::command]
fn start_in_app_update(
    app_handle: tauri::AppHandle,
    state: State<AppState>,
    version: String,
    download_url: String,
) -> Result<Value, String> {
    if state.updater.snapshot().active {
        return Err("正在下载更新中，请稍候".to_string());
    }
    if download_url.trim().is_empty() {
        return Err("当前版本尚未构建完成对应的安装包，请稍后再试".to_string());
    }
    let data_dir = state.data_dir.clone();
    let mgr = Arc::clone(&state.updater);
    tauri::async_runtime::spawn(async move {
        updater::download_and_install(app_handle, data_dir, version, download_url, mgr).await;
    });
    Ok(json!({ "ok": true }))
}

#[tauri::command]
fn get_update_progress(state: State<AppState>) -> updater::UpdateProgress {
    state.updater.snapshot()
}

#[tauri::command]
fn cancel_in_app_update(state: State<AppState>) -> Result<(), String> {
    state.updater.cancel();
    Ok(())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return Err("仅支持打开 https 链接".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        make_cmd("cmd")
            .args(["/C", "start", "", trimmed])
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn generate_topic(
    state: State<'_, AppState>,
    mode: String,
    scene: Option<String>,
) -> Result<TopicCard, String> {
    let settings = load_settings_inner(&state.db);
    if settings.deepseek_api_key.trim().is_empty() {
        return Err("尚未配置 DeepSeek API Key，请先在左侧「AI 出题」中填写".to_string());
    }

    let active_scene = scene
        .as_deref()
        .filter(|s| matches!(*s, "general" | "student" | "workplace" | "creator"))
        .unwrap_or(settings.training_scene.as_str());

    let recent = state.db.recent_topics(25);
    let mode_desc = match mode.as_str() {
        "word" => "请只给出【一个词】（2-5个字的关键词或高频概念，不要写成长句）",
        "debate" => "请给出【一个有争议的辩题】（二选一或反常识立场，让人立刻有冲动表明立场展开论述，14-26字）",
        "question" => "请给出【一个直击场景的开放式问题或情境模拟题】（能勾出真实经历与清晰逻辑，15-30字）",
        _ => "请在【一个词】、【一个辩题】、【一个问题/情境题】三种形式中完全随机挑一种出题",
    };

    let (scene_sys, prompt_hints) = match active_scene {
        "student" => (
            "你是一位专门帮在校学生练习口才、课堂展示、论文/项目答辩、校园辩论与求职面试表达的出题教练。题目要贴近学生真实生活（学习方法、社团合作、专业选择、演讲破冰、答辩追问、实习面试、读书观影感悟、宿舍与社交），接地气、不八股，能让人打开话匣子练习条理清晰的口头表达。必须只输出合法 JSON，不要输出任何额外解释或 markdown 代码块。",
            "[\"思路提示1（先一句话亮明核心观点）\",\"思路提示2（举一个校园、学习或生活里的具体例子）\",\"思路提示3（简短收尾总结你的收获或态度）\"]",
        ),
        "workplace" => (
            "你是一位专门帮职场人士练习口才、向上汇报、项目复盘、跨部门沟通、方案宣讲、说服他人与职场面试表达的出题教练。题目要贴近真实职场情境（项目延期怎么沟通、3分钟电梯汇报、如何说服不同意见的同事、年度述职亮点、一次踩坑复盘、团队协作与管理、行业看法），真实具体不空泛。必须只输出合法 JSON，不要输出任何额外解释或 markdown 代码块。",
            "[\"思路提示1（结论先行：用一句话说清核心判断或目标）\",\"思路提示2（补事实、数据或具体经历作为支撑）\",\"思路提示3（落回下一步可执行动作或希望对方配合什么）\"]",
        ),
        "creator" => (
            "你是一位专门帮主播与内容创作者做表达训练的出题官。题目要极有聊头、接地气、不端着、不鸡汤，让对方对着麦克风能一口气讲出真实观点与故事。题材广泛覆盖生活观察、人际关系、工作赚钱、消费习惯、微妙情绪与时代现象。必须只输出合法 JSON，不要输出任何额外解释或 markdown 代码块。",
            "[\"思路提示1（简短口语化，引导讲具体经历）\",\"思路提示2（引导讲反例或吐槽）\",\"思路提示3（引导落回自己的真实态度）\"]",
        ),
        _ => (
            "你是一位面向所有人的日常口才与即兴表达训练教练。无论对方是想提升日常聊天自然度、公众演讲胆量，还是锻炼即兴把话说清楚的能力，请抛出一个贴近生活、有聊头、不鸡汤的题目（生活观察、人际交往、兴趣见解、成长选择、社会现象、即兴演讲主题）。必须只输出合法 JSON，不要输出任何额外解释或 markdown 代码块。",
            "[\"思路提示1（说出你的第一反应或核心观点）\",\"思路提示2（结合一个亲身经历或身边故事展开）\",\"思路提示3（用一句话收尾，点明你的态度）\"]",
        ),
    };

    let avoid = if recent.is_empty() {
        "无".to_string()
    } else {
        recent.join("、")
    };

    let usr = format!(
        "{mode_desc}。\n\
        不要与以下最近出过的题目重复：{avoid}\n\
        请严格按以下 JSON 格式输出：\n\
        {{\"kind\":\"词 或 辩题 或 问题\",\"title\":\"题目本身\",\"prompts\":{prompt_hints}}}"
    );

    let content = call_deepseek(&settings, scene_sys, &usr, 1.05).await?;
    let v = extract_json_object(&content).ok_or_else(|| "DeepSeek 返回格式无法解析，请再点一次「换一题」".to_string())?;
    let kind = v["kind"].as_str().unwrap_or("问题").trim().to_string();
    let title = v["title"].as_str().unwrap_or("").trim().to_string();
    if title.is_empty() {
        return Err("DeepSeek 返回的题目为空，请重试".to_string());
    }
    let prompts: Vec<String> = v["prompts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .take(3)
                .collect()
        })
        .unwrap_or_default();

    state.db.record_topic(&kind, &title);

    Ok(TopicCard {
        kind,
        title,
        prompts,
        source: format!("DeepSeek · {}", settings.deepseek_model),
        notice: String::new(),
    })
}

#[tauri::command]
fn save_draft(
    state: State<AppState>,
    draft_id: String,
    topic_title: String,
    category: String,
    duration_seconds: f64,
    ext: String,
    audio_base64: String,
) -> Result<Value, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio_base64)
        .map_err(|e| format!("音频解码失败: {e}"))?;
    let clean_id: String = draft_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let clean_ext: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    let clean_ext = if clean_ext.is_empty() { "webm".to_string() } else { clean_ext };

    let ddir = state.data_dir.join("drafts").join(&clean_id);
    fs::create_dir_all(&ddir).map_err(|e| e.to_string())?;
    let fname = format!("recording.{clean_ext}");
    let tmp = ddir.join(format!("{fname}.tmp"));
    fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, ddir.join(&fname)).map_err(|e| e.to_string())?;

    state.db.upsert_draft(&DraftRecord {
        draft_id: clean_id,
        filename: fname,
        topic_title,
        category,
        duration_seconds,
        size_bytes: bytes.len() as i64,
        updated_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
    })?;
    Ok(json!({ "ok": true, "size_bytes": bytes.len() }))
}

#[tauri::command]
fn list_drafts(state: State<AppState>) -> Vec<DraftRecord> {
    state
        .db
        .list_drafts()
        .into_iter()
        .filter(|d| state.data_dir.join("drafts").join(&d.draft_id).join(&d.filename).exists())
        .collect()
}

#[tauri::command]
fn delete_draft(state: State<AppState>, draft_id: String) -> Result<(), String> {
    let _ = state.db.delete_draft(&draft_id);
    let ddir = state.data_dir.join("drafts").join(&draft_id);
    if ddir.exists() {
        let _ = fs::remove_dir_all(&ddir);
    }
    Ok(())
}

fn rand_suffix() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() & 0x00ff_ffff)
        .unwrap_or(123456)
}

#[tauri::command]
fn promote_draft(state: State<AppState>, draft_id: String) -> Result<Value, String> {
    let draft = state.db.get_draft(&draft_id).ok_or("草稿不存在")?;
    let ddir = state.data_dir.join("drafts").join(&draft_id);
    let src = ddir.join(&draft.filename);
    if !src.exists() {
        let _ = state.db.delete_draft(&draft_id);
        return Err("草稿音频文件不存在".to_string());
    }
    let ext = Path::new(&draft.filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("wav");
    let sid = format!("{}_{:06x}", Local::now().format("%Y%m%d_%H%M%S"), rand_suffix());
    let sdir = state.data_dir.join("sessions").join(&sid);
    fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
    let audio_name = format!("raw.{ext}");
    fs::rename(&src, sdir.join(&audio_name)).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&ddir);
    let _ = state.db.delete_draft(&draft_id);

    let rec = SessionRecord {
        id: sid.clone(),
        topic_title: draft.topic_title,
        category: draft.category,
        duration_seconds: draft.duration_seconds,
        created_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        audio_file: audio_name,
        status: "queued".to_string(),
        error: String::new(),
        quotes: Vec::new(),
        transcribed_at: None,
        transcript_raw: String::new(),
        transcript_edited: None,
        segments_json: "[]".to_string(),
        transcribe_elapsed: None,
        self_rating: 0,
    };
    let target_min = load_settings_inner(&state.db).target_minutes;
    state.db.insert_session(&rec)?;
    spawn_transcription(state.data_dir.clone(), Arc::clone(&state.db), sid);
    Ok(session_to_json(&rec, target_min, false))
}

#[tauri::command]
fn submit_recording(
    state: State<AppState>,
    topic_title: String,
    category: String,
    duration_seconds: f64,
    ext: String,
    draft_id: Option<String>,
    audio_base64: String,
) -> Result<Value, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio_base64)
        .map_err(|e| format!("音频解码失败: {e}"))?;
    if bytes.is_empty() {
        return Err("音频数据为空".to_string());
    }
    let clean_ext: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    let clean_ext = if clean_ext.is_empty() { "wav".to_string() } else { clean_ext };

    let sid = format!("{}_{:06x}", Local::now().format("%Y%m%d_%H%M%S"), rand_suffix());
    let sdir = state.data_dir.join("sessions").join(&sid);
    fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
    let audio_name = format!("raw.{clean_ext}");
    let audio_path = sdir.join(&audio_name);
    fs::write(&audio_path, &bytes).map_err(|e| e.to_string())?;

    if let Some(did) = draft_id {
        if !did.is_empty() {
            let _ = state.db.delete_draft(&did);
            let _ = fs::remove_dir_all(state.data_dir.join("drafts").join(did));
        }
    }

    let dur = if duration_seconds > 0.0 {
        (duration_seconds * 100.0).round() / 100.0
    } else if clean_ext == "wav" {
        asr::read_wav_as_f32(&audio_path)
            .map(|(s, sr, _)| ((s.len() as f64 / sr.max(1) as f64) * 100.0).round() / 100.0)
            .unwrap_or(0.0)
    } else {
        0.0
    };

    let title = if topic_title.trim().is_empty() {
        "自由表达".to_string()
    } else {
        topic_title.trim().to_string()
    };

    let rec = SessionRecord {
        id: sid.clone(),
        topic_title: title,
        category: if category.trim().is_empty() { "表达".to_string() } else { category.trim().to_string() },
        duration_seconds: dur,
        created_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        audio_file: audio_name,
        status: "queued".to_string(),
        error: String::new(),
        quotes: Vec::new(),
        transcribed_at: None,
        transcript_raw: String::new(),
        transcript_edited: None,
        segments_json: "[]".to_string(),
        transcribe_elapsed: None,
        self_rating: 0,
    };
    let target_min = load_settings_inner(&state.db).target_minutes;
    state.db.insert_session(&rec)?;
    spawn_transcription(state.data_dir.clone(), Arc::clone(&state.db), sid);
    Ok(session_to_json(&rec, target_min, false))
}

fn session_to_json(rec: &SessionRecord, target_minutes: u32, include_detail: bool) -> Value {
    let text = rec.effective_transcript();
    let char_count = analyzer::count_zh_chars(text);
    let score = analyzer::score_session(rec, target_minutes);
    let mut v = json!({
        "id": rec.id,
        "topic_title": rec.topic_title,
        "category": rec.category,
        "duration_seconds": rec.duration_seconds,
        "created_at": rec.created_at,
        "audio_file": rec.audio_file,
        "status": rec.status,
        "error": rec.error,
        "quotes": rec.quotes,
        "transcribed_at": rec.transcribed_at,
        "char_count": char_count,
        "transcribe_elapsed": rec.transcribe_elapsed,
        "self_rating": rec.self_rating,
        "score": score,
    });
    if include_detail {
        let segs: Value = serde_json::from_str(&rec.segments_json).unwrap_or_else(|_| json!([]));
        v["transcript"] = json!(text);
        v["segments"] = segs;
    } else {
        v["excerpt"] = json!(text.chars().take(120).collect::<String>());
    }
    v
}

#[tauri::command]
fn list_sessions(state: State<AppState>) -> Vec<Value> {
    let target_min = load_settings_inner(&state.db).target_minutes;
    state
        .db
        .list_sessions()
        .unwrap_or_default()
        .iter()
        .map(|r| session_to_json(r, target_min, false))
        .collect()
}

#[tauri::command]
fn get_session(state: State<AppState>, session_id: String) -> Result<Value, String> {
    let target_min = load_settings_inner(&state.db).target_minutes;
    let rec = state
        .db
        .get_session(&session_id)?
        .ok_or_else(|| "未找到该录音记录".to_string())?;
    Ok(session_to_json(&rec, target_min, true))
}

#[tauri::command]
fn update_session(
    state: State<AppState>,
    session_id: String,
    transcript: Option<String>,
    quotes: Option<Vec<QuoteItem>>,
    topic_title: Option<String>,
    self_rating: Option<i32>,
) -> Result<Value, String> {
    state
        .db
        .update_session_user_fields(&session_id, topic_title, quotes, transcript, self_rating)?;
    let settings = load_settings_inner(&state.db);
    if settings.auto_sync_rule_file {
        let _ = compute_style_profile(&state.db, Some(&settings.rule_export_path));
    }
    get_session(state, session_id)
}

#[tauri::command]
fn retranscribe_session(state: State<AppState>, session_id: String) -> Result<(), String> {
    if state.db.get_session(&session_id)?.is_none() {
        return Err("记录不存在".to_string());
    }
    spawn_transcription(state.data_dir.clone(), Arc::clone(&state.db), session_id);
    Ok(())
}

#[tauri::command]
fn delete_session(state: State<AppState>, session_id: String) -> Result<(), String> {
    state.db.delete_session(&session_id)?;
    let d = state.data_dir.join("sessions").join(&session_id);
    if d.exists() {
        let _ = fs::remove_dir_all(&d);
    }
    let settings = load_settings_inner(&state.db);
    if settings.auto_sync_rule_file {
        let _ = compute_style_profile(&state.db, Some(&settings.rule_export_path));
    }
    Ok(())
}

#[tauri::command]
fn get_style_profile(state: State<AppState>) -> Result<Value, String> {
    compute_style_profile(&state.db, None)
}

#[tauri::command]
fn sync_style_profile(state: State<AppState>) -> Result<Value, String> {
    let settings = load_settings_inner(&state.db);
    compute_style_profile(&state.db, Some(&settings.rule_export_path))
}

#[tauri::command]
async fn deep_refine_style(state: State<'_, AppState>) -> Result<Value, String> {
    let settings = load_settings_inner(&state.db);
    if settings.deepseek_api_key.trim().is_empty() {
        return Err("请先在左侧「AI 出题」中填入 DeepSeek API Key".to_string());
    }

    let sessions = state.db.list_sessions()?;
    let samples: Vec<(String, String)> = sessions
        .into_iter()
        .filter(|s| s.status == "done")
        .filter_map(|s| {
            let txt = s.effective_transcript().trim().to_string();
            if txt.chars().count() >= 40 {
                Some((s.topic_title, txt))
            } else {
                None
            }
        })
        .take(6)
        .collect();

    if samples.is_empty() {
        return Err("还没有已转写完成的练习录音，先录一段再点评吧".to_string());
    }

    let corpus = samples
        .iter()
        .enumerate()
        .map(|(i, (title, text))| {
            let clipped: String = text.chars().take(2400).collect();
            format!("### 练习 {}：{title}\n{clipped}", i + 1)
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");

    let (sys, usr) = match settings.training_scene.as_str() {
        "student" => (
            "你是顶级的口才与演讲答辩教练。请根据学生的真实练习录音逐字稿，输出简洁、客观、可落地的 Markdown 教练报告（从三级标题 ### 开始），所有结论必须引用原话作证。",
            format!(
                "请基于以下 {} 次真实口才练习逐字稿，为这位学生生成表达诊断与提升方案：\n\
                ### 1. 逻辑骨架与切入方式（是否观点清晰、有条理）\n\
                ### 2. 表达亮点与感染力（值得保留的自然风格与好例子）\n\
                ### 3. 容易卡壳、重复或削弱说服力的习惯\n\
                ### 4. 下次课堂发言 / 答辩 / 面试可直接落地的 3 条训练建议\n\n\
                真实录音逐字稿如下：\n\n{corpus}",
                samples.len()
            ),
        ),
        "workplace" => (
            "你是顶级的职场沟通与向上汇报教练。请根据用户的真实口语练习逐字稿，输出简洁、犀利、可落地的 Markdown 教练报告（从三级标题 ### 开始），所有结论必须引用原话作证。",
            format!(
                "请基于以下 {} 次真实表达训练逐字稿，生成职场沟通与汇报诊断报告：\n\
                ### 1. 结论先行与结构化表达能力\n\
                ### 2. 听众视角与说服力亮点\n\
                ### 3. 容易显得啰嗦、发散或缺乏重点的语言习惯\n\
                ### 4. 下次汇报 / 复盘 / 跨部门沟通立即可用的 3 条改进动作\n\n\
                真实录音逐字稿如下：\n\n{corpus}",
                samples.len()
            ),
        ),
        "creator" => (
            "你是顶级的中文表达与直播口播教练。请根据主播或创作者真实录音的原始逐字稿，精准提炼其真实表达魅力与可复用建议，输出简洁、可执行、无空话的 Markdown（不要写一级/二级标题，从三级标题 ### 开始），所有结论必须引用原话作证。",
            format!(
                "请基于以下 {} 次真实录音逐字稿，生成个人表达风格与提升建议，包含：\n\
                ### 1. 思维切入与展开路径\n\
                ### 2. 情绪底色与说话感染力（及应避免的套话）\n\
                ### 3. 独特表达习惯与比喻手感\n\
                ### 4. 下次上镜或录稿可直接复用的 5 条表达原则\n\n\
                真实录音逐字稿如下：\n\n{corpus}",
                samples.len()
            ),
        ),
        _ => (
            "你是顶级的口才与个人表达教练。请根据用户的真实练习录音逐字稿，精准剖析其个人语言风格与口才强弱项，输出简洁、可执行、无空话的 Markdown（从三级标题 ### 开始），所有结论必须引用原话作证。",
            format!(
                "请基于以下 {} 次真实口才训练逐字稿，生成个人表达风格与提升报告：\n\
                ### 1. 思维展开方式与逻辑条理\n\
                ### 2. 个人说话特色、情绪底色与亲和力亮点\n\
                ### 3. 高频口癖与影响清晰度的表达习惯\n\
                ### 4. 接下来日常练习口才的 4 条实用建议\n\n\
                真实录音逐字稿如下：\n\n{corpus}",
                samples.len()
            ),
        ),
    };

    let refined = call_deepseek(&settings, sys, &usr, 0.5).await?;
    state.db.set_kv("ai_style_profile", refined.trim())?;
    compute_style_profile(&state.db, Some(&settings.rule_export_path))
}

/* ==================== LOCAL AUDIO RANGE SERVER ==================== */

async fn start_audio_server(data_dir: PathBuf, db: Arc<Database>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind audio server");
    let port = listener.local_addr().unwrap().port();
    let shared_dir = Arc::new(data_dir);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { continue };
            let dir = Arc::clone(&shared_dir);
            let db_ref = Arc::clone(&db);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = socket.read(&mut buf).await else { return };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path_part = first_line.split_whitespace().nth(1).unwrap_or("");
                let Some(sid) = path_part.strip_prefix("/audio/") else {
                    let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                };
                let sid = sid.split('?').next().unwrap_or("");
                if !sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    return;
                }
                let sdir = dir.join("sessions").join(sid);
                let audio_path = db_ref
                    .get_session(sid)
                    .ok()
                    .flatten()
                    .map(|m| sdir.join(m.audio_file))
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| sdir.join("audio_16k.wav"));

                let Ok(mut file) = fs::File::open(&audio_path) else {
                    let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                };
                let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
                let ext = audio_path.extension().and_then(|s| s.to_str()).unwrap_or("wav").to_lowercase();
                let mime = match ext.as_str() {
                    "wav" => "audio/wav",
                    "mp3" => "audio/mpeg",
                    "m4a" | "mp4" => "audio/mp4",
                    "ogg" => "audio/ogg",
                    _ => "audio/webm",
                };

                let range_line = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    .and_then(|l| l.split(':').nth(1))
                    .map(|s| s.trim().to_string());

                let (start, end, is_partial) = if let Some(r) = range_line {
                    if let Some(spec) = r.strip_prefix("bytes=") {
                        let parts: Vec<&str> = spec.split('-').collect();
                        let s = parts.first().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
                        let e = parts
                            .get(1)
                            .and_then(|x| x.parse::<u64>().ok())
                            .unwrap_or_else(|| file_len.saturating_sub(1))
                            .min(file_len.saturating_sub(1));
                        (s, e, true)
                    } else {
                        (0, file_len.saturating_sub(1), false)
                    }
                } else {
                    (0, file_len.saturating_sub(1), false)
                };

                if start >= file_len || start > end {
                    let _ = socket
                        .write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{file_len}\r\n\r\n").as_bytes())
                        .await;
                    return;
                }

                let len = end - start + 1;
                let header = if is_partial {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{file_len}\r\nContent-Length: {len}\r\nAccess-Control-Allow-Origin: *\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\nAccess-Control-Allow-Origin: *\r\n\r\n"
                    )
                };
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                let _ = file.seek(SeekFrom::Start(start));
                let mut remaining = len;
                let mut chunk = vec![0u8; 65536];
                while remaining > 0 {
                    let to_read = (remaining as usize).min(chunk.len());
                    match file.read(&mut chunk[..to_read]) {
                        Ok(0) => break,
                        Ok(read_n) => {
                            if socket.write_all(&chunk[..read_n]).await.is_err() {
                                break;
                            }
                            remaining -= read_n as u64;
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    });
    port
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let data_dir = resolve_data_dir();
    let _ = fs::create_dir_all(data_dir.join("sessions"));
    let _ = fs::create_dir_all(data_dir.join("drafts"));
    let _ = fs::create_dir_all(data_dir.join("models"));

    let db = Arc::new(Database::open(&data_dir).expect("failed to open sqlite database"));
    let downloader = Arc::new(DownloadManager::new());
    let updater = Arc::new(UpdateManager::new());
    let recorder = Arc::new(NativeRecorder::new());

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let audio_port = rt.block_on(start_audio_server(data_dir.clone(), Arc::clone(&db)));
    std::thread::spawn(move || {
        rt.block_on(std::future::pending::<()>());
    });

    let init_settings = load_settings_inner(&db);
    let init_theme = init_settings.theme_mode.clone();

    tauri::Builder::default()
        .setup(move |app| {
            app.manage(AppState {
                data_dir,
                db,
                downloader,
                updater,
                recorder,
                audio_port,
            });

            if let Some(main_win) = app.get_webview_window("main") {
                apply_native_window_theme(&main_win, &init_theme);

                #[cfg(target_os = "windows")]
                {
                    let _ = main_win.set_decorations(false);
                    let mica_ok = main_win
                        .set_effects(
                            tauri::window::EffectsBuilder::new()
                                .effect(tauri::window::Effect::Mica)
                                .build(),
                        )
                        .is_ok();
                    if !mica_ok {
                        let _ = main_win.set_effects(
                            tauri::window::EffectsBuilder::new()
                                .effect(tauri::window::Effect::Acrylic)
                                .build(),
                        );
                    }
                }
            }

            #[cfg(target_os = "macos")]
            {
                let handle = app.handle();
                let app_menu = Submenu::with_items(
                    handle,
                    "开口练",
                    true,
                    &[
                        &PredefinedMenuItem::about(handle, Some("关于开口练"), None)?,
                        &PredefinedMenuItem::separator(handle)?,
                        &PredefinedMenuItem::hide(handle, Some("隐藏开口练"))?,
                        &PredefinedMenuItem::hide_others(handle, Some("隐藏其他"))?,
                        &PredefinedMenuItem::show_all(handle, Some("全部显示"))?,
                        &PredefinedMenuItem::separator(handle)?,
                        &PredefinedMenuItem::quit(handle, Some("退出开口练"))?,
                    ],
                )?;
                let edit_menu = Submenu::with_items(
                    handle,
                    "编辑",
                    true,
                    &[
                        &PredefinedMenuItem::undo(handle, Some("撤销"))?,
                        &PredefinedMenuItem::redo(handle, Some("重做"))?,
                        &PredefinedMenuItem::separator(handle)?,
                        &PredefinedMenuItem::cut(handle, Some("剪切"))?,
                        &PredefinedMenuItem::copy(handle, Some("拷贝"))?,
                        &PredefinedMenuItem::paste(handle, Some("粘贴"))?,
                        &PredefinedMenuItem::select_all(handle, Some("全选"))?,
                    ],
                )?;
                let window_menu = Submenu::with_items(
                    handle,
                    "窗口",
                    true,
                    &[
                        &PredefinedMenuItem::minimize(handle, Some("最小化"))?,
                        &PredefinedMenuItem::maximize(handle, Some("缩放"))?,
                        &PredefinedMenuItem::separator(handle)?,
                        &PredefinedMenuItem::close_window(handle, Some("关闭窗口"))?,
                    ],
                )?;
                let menu = Menu::with_items(handle, &[&app_menu, &edit_menu, &window_menu])?;
                app.set_menu(menu)?;
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            complete_onboarding,
            set_theme_mode,
            set_training_scene,
            check_system_permissions,
            request_microphone_permission,
            open_permission_settings,
            rec_start,
            rec_pause,
            rec_resume,
            rec_status,
            rec_backup_draft,
            rec_cancel,
            rec_finish,
            scan_asr_models,
            select_asr_model,
            download_asr_model,
            get_asr_download_status,
            cancel_asr_download,
            get_system_appearance,
            window_minimize,
            window_toggle_maximize,
            window_close,
            check_for_updates,
            start_in_app_update,
            get_update_progress,
            cancel_in_app_update,
            open_external_url,
            save_settings,
            set_custom_avatar,
            reset_custom_avatar,
            fetch_provider_models,
            test_deepseek,
            generate_topic,
            save_draft,
            list_drafts,
            delete_draft,
            promote_draft,
            submit_recording,
            list_sessions,
            get_session,
            update_session,
            retranscribe_session,
            delete_session,
            get_style_profile,
            sync_style_profile,
            deep_refine_style,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
