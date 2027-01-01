use base64::Engine;
use chrono::Local;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::menu::{Menu, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, State};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static NATIVE_GLASS_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Copy, Clone)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Copy, Clone)]
struct CGSize {
    width: f64,
    height: f64,
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Copy, Clone)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[cfg(target_os = "macos")]
unsafe impl objc2::encode::Encode for CGPoint {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGPoint",
        &[f64::ENCODING, f64::ENCODING],
    );
}

#[cfg(target_os = "macos")]
unsafe impl objc2::encode::Encode for CGSize {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGSize",
        &[f64::ENCODING, f64::ENCODING],
    );
}

#[cfg(target_os = "macos")]
unsafe impl objc2::encode::Encode for CGRect {
    const ENCODING: objc2::encode::Encoding = objc2::encode::Encoding::Struct(
        "CGRect",
        &[CGPoint::ENCODING, CGSize::ENCODING],
    );
}

/// 在 macOS 26/27+ 上直接挂载原生 AppKit `NSGlassEffectView` 作为窗口底层材质，
/// 100% 跟随系统「外观」里的 Liquid Glass 透明/着色、浅色/深色、降低透明度设置。
/// 若旧版系统无该类，自动回退到原生 `NSVisualEffectView`。
#[cfg(target_os = "macos")]
#[allow(dead_code)]
fn install_native_macos_glass(window: &tauri::WebviewWindow) -> bool {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    let Ok(ns_win_ptr) = window.ns_window() else {
        return false;
    };
    let ns_win = ns_win_ptr as *mut AnyObject;
    if ns_win.is_null() {
        return false;
    }

    unsafe {
        let content_view: *mut AnyObject = msg_send![ns_win, contentView];
        if content_view.is_null() {
            return false;
        }
        let bounds: CGRect = msg_send![content_view, bounds];

        let Some(glass_cls) = AnyClass::get(c"NSGlassEffectView") else {
            // 回退到旧版 macOS NSVisualEffectView
            let _ = window.set_effects(
                tauri::window::EffectsBuilder::new()
                    .effect(tauri::window::Effect::HudWindow)
                    .state(tauri::window::EffectState::Active)
                    .radius(18.0)
                    .build(),
            );
            return false;
        };

        let allocated: *mut AnyObject = msg_send![glass_cls, alloc];
        let glass_view: *mut AnyObject = msg_send![allocated, initWithFrame: bounds];
        if glass_view.is_null() {
            return false;
        }

        // NSViewWidthSizable (1 << 1) | NSViewHeightSizable (1 << 4) = 18
        let _: () = msg_send![glass_view, setAutoresizingMask: 18usize];
        // Regular Liquid Glass style (自动遵循系统 NSGlassTintAmount 与浅/深色外观)
        let _: () = msg_send![glass_view, setStyle: 0isize];
        let _: () = msg_send![glass_view, setCornerRadius: 18.0f64];

        // 插入到 WKWebView 之下作为整窗真实系统玻璃背板
        let subviews: *mut AnyObject = msg_send![content_view, subviews];
        let count: usize = if subviews.is_null() { 0 } else { msg_send![subviews, count] };
        if count > 0 {
            let first: *mut AnyObject = msg_send![subviews, objectAtIndex: 0usize];
            // NSWindowBelow = -1
            let _: () = msg_send![content_view, addSubview: glass_view, positioned: -1isize, relativeTo: first];
        } else {
            let _: () = msg_send![content_view, addSubview: glass_view];
        }
        // Release our +1 alloc ownership now that superview retains it
        let _: () = msg_send![glass_view, release];
        true
    }
}

fn read_default_str(domain: &str, key: &str) -> Option<String> {
    let out = Command::new("/usr/bin/defaults")
        .args(["read", domain, key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[tauri::command]
fn get_system_appearance() -> Value {
    let glass_tint_amount = read_default_str("-g", "NSGlassTintAmount")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.35)
        .clamp(0.0, 1.0);

    let reduce_transparency = read_default_str("com.apple.universalaccess", "reduceTransparency")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let increase_contrast = read_default_str("com.apple.universalaccess", "increaseContrast")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let accent_code = read_default_str("-g", "AppleAccentColor")
        .and_then(|s| s.parse::<i32>().ok());

    json!({
        "native_glass_active": NATIVE_GLASS_ACTIVE.load(Ordering::Relaxed),
        "glass_tint_amount": glass_tint_amount,
        "reduce_transparency": reduce_transparency,
        "increase_contrast": increase_contrast,
        "accent_code": accent_code,
    })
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
    pub rule_export_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        let default_export = PathBuf::from("/Users/zyk/Desktop/自媒体/文案规则/我的个人口播风格档案.md");
        let export_str = if default_export.parent().map(|p| p.exists()).unwrap_or(false) {
            default_export.to_string_lossy().to_string()
        } else {
            dirs::desktop_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("我的个人口播风格档案.md")
                .to_string_lossy()
                .to_string()
        };

        Self {
            target_minutes: 10,
            auto_sync_rule_file: true,
            initial_prompt: "这是一段中文口播观点表达录音，请使用简体中文和自然口语标点。常见词：张有宽，AI 自媒体，Skill，Agent，Codex，Claude Code，SOP，选题，口播，流量。".to_string(),
            custom_notes: String::new(),
            deepseek_api_key: std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
            deepseek_base_url: "https://api.deepseek.com".to_string(),
            deepseek_model: "deepseek-flash".to_string(),
            rule_export_path: export_str,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicCard {
    pub kind: String, // "词" | "辩题" | "问题"
    pub title: String,
    pub prompts: Vec<String>,
    pub source: String, // "deepseek" | "builtin"
    #[serde(default)]
    pub notice: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteItem {
    pub text: String,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub topic_title: String,
    pub category: String,
    pub duration_seconds: f64,
    pub created_at: String,
    pub audio_file: String,
    pub status: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub quotes: Vec<QuoteItem>,
    #[serde(default)]
    pub transcribed_at: Option<String>,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub scripts_dir: PathBuf,
    pub audio_port: u16,
    pub recent_titles: RwLock<Vec<String>>,
    pub settings_lock: RwLock<()>,
}

fn enhanced_path() -> String {
    let base = std::env::var("PATH").unwrap_or_default();
    let home = dirs::home_dir()
        .map(|h| h.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{home}/bin:/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:{base}")
}

fn find_bin(name: &str) -> String {
    let candidates = [
        format!("/usr/local/bin/{name}"),
        format!("/opt/homebrew/bin/{name}"),
        format!("/usr/bin/{name}"),
    ];
    for c in candidates {
        if Path::new(&c).exists() {
            return c;
        }
    }
    name.to_string()
}

fn resolve_data_dir() -> PathBuf {
    let workspace_data = PathBuf::from("/Users/zyk/Desktop/自媒体/口播风格训练台/data");
    if workspace_data.parent().map(|p| p.exists()).unwrap_or(false) {
        let _ = fs::create_dir_all(&workspace_data);
        return workspace_data;
    }
    let dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.zyk.voicestylestudio")
        .join("data");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn resolve_scripts_dir(app: &AppHandle) -> PathBuf {
    if let Ok(res_dir) = app.path().resource_dir() {
        let bundled = res_dir.join("scripts");
        if bundled.join("transcribe_worker.py").exists() {
            return bundled;
        }
    }
    let dev_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts");
    if dev_dir.join("transcribe_worker.py").exists() {
        return dev_dir;
    }
    PathBuf::from("/Users/zyk/Desktop/project/voice-style-studio/src-tauri/scripts")
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop_settings.json")
}

fn load_settings_inner(data_dir: &Path) -> Settings {
    let p = settings_path(data_dir);
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(mut s) = serde_json::from_str::<Settings>(&raw) {
            if s.deepseek_base_url.trim().is_empty() {
                s.deepseek_base_url = "https://api.deepseek.com".to_string();
            }
            if s.deepseek_model.trim().is_empty() {
                s.deepseek_model = "deepseek-flash".to_string();
            }
            if s.rule_export_path.trim().is_empty() {
                s.rule_export_path = Settings::default().rule_export_path;
            }
            return s;
        }
    }
    Settings::default()
}

fn save_settings_inner(data_dir: &Path, s: &Settings) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let p = settings_path(data_dir);
    let tmp = data_dir.join("desktop_settings.json.tmp");
    let raw = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    Ok(())
}

fn probe_duration(path: &Path) -> f64 {
    let out = Command::new(find_bin("ffprobe"))
        .env("PATH", enhanced_path())
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            if let Ok(s) = String::from_utf8(o.stdout) {
                if let Ok(v) = s.trim().parse::<f64>() {
                    if v > 0.0 {
                        return (v * 100.0).round() / 100.0;
                    }
                }
            }
        }
    }
    0.0
}

fn run_style_cli(data_dir: &Path, scripts_dir: &Path, export_path: Option<&str>) -> Result<Value, String> {
    let sessions_dir = data_dir.join("sessions");
    let settings = load_settings_inner(data_dir);
    let notes_file = data_dir.join("custom_notes.txt");
    let ai_file = data_dir.join("ai_style_profile.md");
    let _ = fs::write(&notes_file, &settings.custom_notes);

    let mut cmd = Command::new(find_bin("python3"));
    cmd.env("PATH", enhanced_path())
        .arg(scripts_dir.join("analyze_cli.py"))
        .arg(&sessions_dir)
        .arg(&notes_file)
        .arg(&ai_file);
    if let Some(ep) = export_path {
        if !ep.trim().is_empty() {
            cmd.arg(ep);
        }
    }
    let out = cmd.output().map_err(|e| format!("无法执行分析脚本: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("风格分析失败: {err}"));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<Value>(&stdout).map_err(|e| format!("解析风格结果失败: {e}"))
}

fn spawn_transcription(data_dir: PathBuf, scripts_dir: PathBuf, session_id: String) {
    std::thread::spawn(move || {
        let sdir = data_dir.join("sessions").join(&session_id);
        let meta_file = sdir.join("meta.json");

        let update_meta = |patch: Box<dyn FnOnce(&mut SessionMeta)>| {
            if let Ok(raw) = fs::read_to_string(&meta_file) {
                if let Ok(mut meta) = serde_json::from_str::<SessionMeta>(&raw) {
                    patch(&mut meta);
                    if let Ok(s) = serde_json::to_string_pretty(&meta) {
                        let tmp = sdir.join("meta.json.tmp");
                        let _ = fs::write(&tmp, s);
                        let _ = fs::rename(&tmp, &meta_file);
                    }
                }
            }
        };

        let meta: SessionMeta = match fs::read_to_string(&meta_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            Some(m) => m,
            None => return,
        };

        let raw_audio = sdir.join(&meta.audio_file);
        let wav_path = sdir.join("audio_16k.wav");
        let tr_json = sdir.join("transcript.json");

        update_meta(Box::new(|m| {
            m.status = "converting".to_string();
            m.error.clear();
        }));

        let ff = Command::new(find_bin("ffmpeg"))
            .env("PATH", enhanced_path())
            .args(["-y", "-i"])
            .arg(&raw_audio)
            .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
            .arg(&wav_path)
            .output();

        match ff {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).to_string();
                update_meta(Box::new(move |m| {
                    m.status = "error".to_string();
                    m.error = format!("ffmpeg 转码失败: {}", err.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>());
                }));
                return;
            }
            Err(e) => {
                update_meta(Box::new(move |m| {
                    m.status = "error".to_string();
                    m.error = format!("无法启动 ffmpeg: {e}");
                }));
                return;
            }
        }

        let dur = probe_duration(&wav_path);
        if dur > 0.0 {
            update_meta(Box::new(move |m| m.duration_seconds = dur));
        }

        update_meta(Box::new(|m| m.status = "transcribing".to_string()));

        let settings = load_settings_inner(&data_dir);
        let venv_py = dirs::home_dir()
            .unwrap_or_default()
            .join(".local/share/video-transcribe-venv/bin/python3");
        let py_bin = if venv_py.exists() {
            venv_py.to_string_lossy().to_string()
        } else {
            find_bin("python3")
        };

        let tr = Command::new(&py_bin)
            .env("PATH", enhanced_path())
            .arg(scripts_dir.join("transcribe_worker.py"))
            .arg(&wav_path)
            .arg(&tr_json)
            .arg(&settings.initial_prompt)
            .output();

        match tr {
            Ok(o) if o.status.success() => {
                let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
                update_meta(Box::new(move |m| {
                    m.status = "done".to_string();
                    m.error.clear();
                    m.transcribed_at = Some(now);
                }));
                if settings.auto_sync_rule_file {
                    let _ = run_style_cli(&data_dir, &scripts_dir, Some(&settings.rule_export_path));
                }
            }
            Ok(o) => {
                let err_txt = if !o.stderr.is_empty() {
                    String::from_utf8_lossy(&o.stderr).to_string()
                } else {
                    String::from_utf8_lossy(&o.stdout).to_string()
                };
                update_meta(Box::new(move |m| {
                    m.status = "error".to_string();
                    m.error = format!("Whisper 转写失败: {}", err_txt.chars().rev().take(360).collect::<String>().chars().rev().collect::<String>());
                }));
            }
            Err(e) => {
                update_meta(Box::new(move |m| {
                    m.status = "error".to_string();
                    m.error = format!("无法启动 Whisper 转写: {e}");
                }));
            }
        }
    });
}

#[allow(dead_code)]
fn builtin_topics() -> Vec<TopicCard> {
    let items: &[(&str, &str, &[&str])] = &[
        ("词", "体面", &["你最近一次为了“体面”硬撑，是什么场景？", "体面到底是保护自己，还是最贵的内耗？", "什么时候你开始不在乎别人怎么看你体不体面了？"]),
        ("词", "装熟", &["你平时刷视频或社交里，最受不了哪种“强行装熟”？", "真诚的亲近和油腻的讨好，界线到底在哪？", "你自己在表达里，最想保持怎样的距离感？"]),
        ("词", "沉没成本", &["聊一件你明知道该放手，却硬拖了很久才止损的事。", "当时真正拉住你不敢退出的，是钱、时间还是面子？", "如果现在给那个时候的自己递一张纸条，写什么？"]),
        ("词", "笨功夫", &["你做过的事里，哪一件看起来最笨、但后来最值？", "为什么大家都想找捷径，反而越走越焦虑？", "你现在愿意每天花 30 分钟死磕的笨功夫是什么？"]),
        ("词", "松弛感", &["你身边真正让你觉得“松弛”的人是什么样的？", "假松弛和真松弛一眼怎么看出来？", "你自己在什么状态下最紧绷，什么时候最放松？"]),
        ("词", "掌控感", &["生活里哪件小事失控，会让你特别烦躁？", "当我们想把一切都规划好时，其实是在害怕什么？", "有没有哪次“计划全乱了”，结果反而挺好的经历？"]),
        ("词", "新鲜感", &["一件事过了前两周的新鲜劲，你是怎么继续往下干的？", "人到底是在喜欢一件事，还是只喜欢刚开始的兴奋？", "有什么事是你做了很久还没腻的？"]),
        ("词", "讨好", &["你有没有下意识答应过一件自己根本不想干的事？", "为什么拒绝别人一句“我不方便”，有时候这么难？", "第一次硬着头皮说“不”之后，事情真的变糟了吗？"]),
        ("辩题", "普通人应该先赚快钱，还是先攒长线复利？", &["先站个队：如果现在手里只有 3 个月生活费，你怎么选？", "你见过多少人打着“长期主义”的旗号，其实是在逃避变现？", "有没有可能把两者拆开，一边兜底一边攒复利？"]),
        ("辩题", "“先完成再完美”是好习惯，还是在给敷衍找借口？", &["什么事必须先发出去再改，什么事绝对不能凑合？", "举一个你自己太糙发出去翻车，或者抠细节根本没发出来的例子。", "你心里“及格能交卷”的最低标准到底在哪？"]),
        ("辩题", "AI 越来越强，普通人更值钱的到底是“效率”还是“品味”？", &["同样用 AI，为什么有人做出来的东西一眼廉价，有人就很有质感？", "品味这种东西是天生的，还是能靠大量看和练攒出来的？", "未来 3 年，你最想把时间押在哪个能力上？"]),
        ("辩题", "成年人该不该在朋友圈/公开平台暴露自己的脆弱？", &["刷到别人晒崩溃或卖惨，你心里第一反应是什么？", "“真实袒露”和“博取同情”差在哪个细节？", "你自己在网上愿意讲到什么程度？"]),
        ("辩题", "好内容是“算出来的”，还是“憋不住说出来的”？", &["你刷到过哪些数据很爆但你看完毫无印象的视频？", "当一个创作者满脑子只有完播率时，表达会变成什么样？", "你怎么平衡“自己想说”和“观众想听”？"]),
        ("问题", "如果你必须把过去 1 年删掉 80% 的待办，只留 3 件事，你留哪 3 件？", &["先说你最想立刻砍掉、其实一直没啥用的一件事。", "留下的这 3 件事，哪一件是你现在做得最少的？", "为什么真正重要的事，平时反而最容易被挤掉？"]),
        ("问题", "有哪些道理你以前听着觉得像废话，踩完坑才发现是真的？", &["挑一条当年别人劝你、你根本没听进去的话。", "那个坑具体是怎么让你痛醒的？", "现在你跟别人讲这个道理，别人听不进去时你会怎么想？"]),
        ("问题", "为什么我们明明很累了，晚上还是忍不住刷手机不肯睡？", &["你昨晚睡前最后半小时在刷什么？当时心里什么感觉？", "这到底是习惯问题，还是白天根本没有属于自己的时间？", "你试过最管用的一次“早睡自救”是什么？"]),
        ("问题", "如果有一个完全不用考虑变现的账号，你最想每天在上面聊什么？", &["抛开流量和人设，你平时跟朋友吃饭最爱吐槽或安利什么？", "为什么一打开镜头，那些原本聊得很嗨的话就说不出来了？", "能不能现在就当没开镜头，直接聊一段那个话题？"]),
        ("问题", "你最近一次“突然觉得自己长大了一点”，是因为哪件小事？", &["把那个具体的时间、地点和触发瞬间讲出来。", "如果是三年前的你遇到同样的事，会怎么反应？", "这种变化让你觉得踏实，还是有点遗憾？"]),
    ];
    items
        .iter()
        .map(|(k, t, ps)| TopicCard {
            kind: (*k).to_string(),
            title: (*t).to_string(),
            prompts: ps.iter().map(|s| (*s).to_string()).collect(),
            source: "builtin".to_string(),
            notice: String::new(),
        })
        .collect()
}

#[allow(dead_code)]
fn pick_builtin(mode: &str, recent: &[String]) -> TopicCard {
    let all = builtin_topics();
    let target_kind = match mode {
        "word" => Some("词"),
        "debate" => Some("辩题"),
        "question" => Some("问题"),
        _ => None,
    };
    let mut pool: Vec<TopicCard> = all
        .into_iter()
        .filter(|t| target_kind.map(|k| t.kind == k).unwrap_or(true))
        .filter(|t| !recent.iter().any(|r| r == &t.title))
        .collect();
    if pool.is_empty() {
        pool = builtin_topics()
            .into_iter()
            .filter(|t| target_kind.map(|k| t.kind == k).unwrap_or(true))
            .collect();
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    pool[nanos % pool.len()].clone()
}

fn build_chat_endpoint(base_url: &str) -> String {
    let b = base_url.trim().trim_end_matches('/');
    if b.ends_with("/chat/completions") {
        b.to_string()
    } else if b.ends_with("/v1") {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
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
        return Err("尚未配置 DeepSeek API Key".to_string());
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
        .map_err(|e| format!("请求 DeepSeek 失败: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        // 如果官方端点不支持自定义模型名（如 deepseek-flash），自动尝试回退到 deepseek-chat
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
                .map_err(|e| format!("回退 deepseek-chat 请求失败: {e}"))?;
            let fb_status = fb_resp.status();
            let fb_text = fb_resp.text().await.map_err(|e| e.to_string())?;
            if fb_status.is_success() {
                let v: Value = serde_json::from_str(&fb_text).map_err(|e| format!("解析响应失败: {e}"))?;
                return v["choices"][0]["message"]["content"]
                    .as_str()
                    .map(|s| s.to_string())
                    .ok_or_else(|| "DeepSeek 返回内容为空".to_string());
            }
        }
        return Err(format!("DeepSeek 接口返回 {status}: {}", text.chars().take(240).collect::<String>()));
    }

    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析响应失败: {e}"))?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "DeepSeek 返回内容为空".to_string())
}

/* ==================== TAURI COMMANDS ==================== */

const GITHUB_REPO: &str = "zkassing/voice-style-studio";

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
            if name.ends_with(".dmg") || name.ends_with(".zip") {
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
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return Err("仅支持打开 https 链接".to_string());
    }
    Command::new("/usr/bin/open")
        .arg(trimmed)
        .spawn()
        .map_err(|e| format!("无法打开浏览器: {e}"))?;
    Ok(())
}

#[tauri::command]
fn get_bootstrap(state: State<AppState>) -> Value {
    let settings = load_settings_inner(&state.data_dir);
    let venv_ready = dirs::home_dir()
        .unwrap_or_default()
        .join(".local/share/video-transcribe-venv/bin/python3")
        .exists();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "repo": GITHUB_REPO,
        "settings": settings,
        "audio_port": state.audio_port,
        "venv_whisper_ready": venv_ready,
        "data_dir": state.data_dir.to_string_lossy(),
    })
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: Settings) -> Result<Settings, String> {
    let _g = state.settings_lock.write();
    save_settings_inner(&state.data_dir, &settings)?;
    Ok(settings)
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
    Ok(json!({
        "ok": true,
        "reply": reply.trim()
    }))
}

#[tauri::command]
async fn generate_topic(state: State<'_, AppState>, mode: String) -> Result<TopicCard, String> {
    let settings = load_settings_inner(&state.data_dir);
    let recent = state.recent_titles.read().clone();

    if settings.deepseek_api_key.trim().is_empty() {
        return Err("尚未配置 DeepSeek API Key，请先在左侧「AI 出题」中填写".to_string());
    }

    let mode_desc = match mode.as_str() {
        "word" => "请只给出【一个词】（2-5个字的日常/情绪/现象关键词，例如：体面、松弛感、沉没成本、装熟、分寸感、将就、边界、钝感力等，不要写成长句）",
        "debate" => "请给出【一个有争议的辩题】（二选一或反常识立场，让人立刻有冲动站队反驳，15-26字）",
        "question" => "请给出【一个直击生活或思考的开放式问题】（像老朋友深夜聊天会问的问题，能勾出真实经历，15-28字）",
        _ => "请在【一个词】、【一个辩题】、【一个问题】三种形式中完全随机挑一种出题",
    };

    let avoid = if recent.is_empty() {
        "无".to_string()
    } else {
        recent.iter().rev().take(15).cloned().collect::<Vec<_>>().join("、")
    };

    let sys = "你是一个帮自媒体创作者做「10分钟自由口播表达训练」的出题官。你的目标不是考知识点，而是抛出一个极有聊头、接地气、不端着、不鸡汤的引子，让对方对着麦克风能一口气讲 10 分钟真话。题材可以广泛覆盖生活观察、人际关系、工作赚钱、内容创作、消费习惯、微妙情绪、时代现象，不要总是局限于 AI 或自媒体套话。必须只输出合法 JSON，不要输出任何额外解释或 markdown 代码块。";
    let usr = format!(
        "{mode_desc}。\n\
        不要与以下最近出过的题目重复：{avoid}\n\
        请严格按以下 JSON 格式输出：\n\
        {{\"kind\":\"词 或 辩题 或 问题\",\"title\":\"题目本身\",\"prompts\":[\"防卡壳追问1（简短口语化，引导讲具体经历）\",\"防卡壳追问2（引导讲反例或吐槽）\",\"防卡壳追问3（引导落回自己的真实态度）\"]}}"
    );

    let content = call_deepseek(&settings, sys, &usr, 1.05).await?;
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

    let mut rec = state.recent_titles.write();
    rec.push(title.clone());
    if rec.len() > 30 {
        rec.remove(0);
    }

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

    let meta = json!({
        "draft_id": clean_id,
        "filename": fname,
        "topic_title": topic_title,
        "category": category,
        "duration_seconds": duration_seconds,
        "size_bytes": bytes.len(),
        "updated_at": Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
    });
    fs::write(ddir.join("draft.json"), serde_json::to_string_pretty(&meta).unwrap()).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "size_bytes": bytes.len() }))
}

#[tauri::command]
fn list_drafts(state: State<AppState>) -> Vec<Value> {
    let drafts_dir = state.data_dir.join("drafts");
    let mut list = Vec::new();
    if let Ok(entries) = fs::read_dir(&drafts_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Ok(raw) = fs::read_to_string(p.join("draft.json")) {
                    if let Ok(mut v) = serde_json::from_str::<Value>(&raw) {
                        if let Some(fname) = v["filename"].as_str() {
                            if let Ok(md) = fs::metadata(p.join(fname)) {
                                v["size_bytes"] = json!(md.len());
                                list.push(v);
                            }
                        }
                    }
                }
            }
        }
    }
    list
}

#[tauri::command]
fn delete_draft(state: State<AppState>, draft_id: String) -> Result<(), String> {
    let ddir = state.data_dir.join("drafts").join(&draft_id);
    if ddir.exists() {
        fs::remove_dir_all(&ddir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn promote_draft(state: State<AppState>, draft_id: String) -> Result<SessionMeta, String> {
    let ddir = state.data_dir.join("drafts").join(&draft_id);
    let raw = fs::read_to_string(ddir.join("draft.json")).map_err(|_| "草稿不存在".to_string())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let fname = v["filename"].as_str().ok_or("草稿文件缺失")?;
    let src = ddir.join(fname);
    if !src.exists() {
        return Err("草稿音频文件不存在".to_string());
    }
    let ext = Path::new(fname)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("webm");
    let sid = format!("{}_{:06x}", Local::now().format("%Y%m%d_%H%M%S"), rand_suffix());
    let sdir = state.data_dir.join("sessions").join(&sid);
    fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
    let audio_name = format!("raw.{ext}");
    fs::rename(&src, sdir.join(&audio_name)).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&ddir);

    let meta = SessionMeta {
        id: sid.clone(),
        topic_title: v["topic_title"].as_str().unwrap_or("恢复的录音").to_string(),
        category: v["category"].as_str().unwrap_or("草稿恢复").to_string(),
        duration_seconds: v["duration_seconds"].as_f64().unwrap_or(0.0),
        created_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        audio_file: audio_name,
        status: "queued".to_string(),
        error: String::new(),
        quotes: Vec::new(),
        transcribed_at: None,
    };
    fs::write(sdir.join("meta.json"), serde_json::to_string_pretty(&meta).unwrap()).map_err(|e| e.to_string())?;
    spawn_transcription(state.data_dir.clone(), state.scripts_dir.clone(), sid);
    Ok(meta)
}

fn rand_suffix() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() & 0x00ff_ffff)
        .unwrap_or(123456)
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
) -> Result<SessionMeta, String> {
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
    let clean_ext = if clean_ext.is_empty() { "webm".to_string() } else { clean_ext };

    let sid = format!("{}_{:06x}", Local::now().format("%Y%m%d_%H%M%S"), rand_suffix());
    let sdir = state.data_dir.join("sessions").join(&sid);
    fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
    let audio_name = format!("raw.{clean_ext}");
    let audio_path = sdir.join(&audio_name);
    fs::write(&audio_path, &bytes).map_err(|e| e.to_string())?;

    if let Some(did) = draft_id {
        if !did.is_empty() {
            let _ = fs::remove_dir_all(state.data_dir.join("drafts").join(did));
        }
    }

    let dur = if duration_seconds > 0.0 {
        (duration_seconds * 100.0).round() / 100.0
    } else {
        probe_duration(&audio_path)
    };

    let title = if topic_title.trim().is_empty() {
        "自由表达".to_string()
    } else {
        topic_title.trim().to_string()
    };

    let meta = SessionMeta {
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
    };
    fs::write(sdir.join("meta.json"), serde_json::to_string_pretty(&meta).unwrap()).map_err(|e| e.to_string())?;
    spawn_transcription(state.data_dir.clone(), state.scripts_dir.clone(), sid);
    Ok(meta)
}

#[tauri::command]
fn list_sessions(state: State<AppState>) -> Vec<Value> {
    let sessions_dir = state.data_dir.join("sessions");
    let mut items: Vec<(String, Value)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let d = entry.path();
            if !d.is_dir() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(d.join("meta.json")) else { continue };
            let Ok(mut v) = serde_json::from_str::<Value>(&raw) else { continue };
            let tr = fs::read_to_string(d.join("transcript.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or_else(|| json!({}));
            let text = tr["edited_text"]
                .as_str()
                .or_else(|| tr["text"].as_str())
                .unwrap_or("");
            let char_count = text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
            v["char_count"] = json!(char_count);
            v["excerpt"] = json!(text.chars().take(120).collect::<String>());
            let created = v["created_at"].as_str().unwrap_or("").to_string();
            items.push((created, v));
        }
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, v)| v).collect()
}

#[tauri::command]
fn get_session(state: State<AppState>, session_id: String) -> Result<Value, String> {
    let d = state.data_dir.join("sessions").join(&session_id);
    let raw = fs::read_to_string(d.join("meta.json")).map_err(|_| "未找到该录音记录".to_string())?;
    let mut v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let tr = fs::read_to_string(d.join("transcript.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    let text = tr["edited_text"]
        .as_str()
        .or_else(|| tr["text"].as_str())
        .unwrap_or("");
    let char_count = text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
    v["transcript"] = json!(text);
    v["segments"] = tr["segments"].clone();
    v["char_count"] = json!(char_count);
    v["transcribe_elapsed"] = tr["elapsed_seconds"].clone();
    Ok(v)
}

#[tauri::command]
fn update_session(
    state: State<AppState>,
    session_id: String,
    transcript: Option<String>,
    quotes: Option<Vec<QuoteItem>>,
    topic_title: Option<String>,
) -> Result<Value, String> {
    let d = state.data_dir.join("sessions").join(&session_id);
    let meta_file = d.join("meta.json");
    let raw = fs::read_to_string(&meta_file).map_err(|_| "记录不存在".to_string())?;
    let mut meta: SessionMeta = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if let Some(q) = quotes {
        meta.quotes = q;
    }
    if let Some(t) = topic_title {
        if !t.trim().is_empty() {
            meta.topic_title = t.trim().to_string();
        }
    }
    fs::write(&meta_file, serde_json::to_string_pretty(&meta).unwrap()).map_err(|e| e.to_string())?;

    if let Some(txt) = transcript {
        let tr_file = d.join("transcript.json");
        let mut tr = fs::read_to_string(&tr_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(|| json!({"text": "", "segments": []}));
        tr["edited_text"] = json!(txt);
        fs::write(&tr_file, serde_json::to_string_pretty(&tr).unwrap()).map_err(|e| e.to_string())?;
    }

    let settings = load_settings_inner(&state.data_dir);
    if settings.auto_sync_rule_file {
        let _ = run_style_cli(&state.data_dir, &state.scripts_dir, Some(&settings.rule_export_path));
    }
    get_session(state, session_id)
}

#[tauri::command]
fn retranscribe_session(state: State<AppState>, session_id: String) -> Result<(), String> {
    let meta_file = state.data_dir.join("sessions").join(&session_id).join("meta.json");
    if !meta_file.exists() {
        return Err("记录不存在".to_string());
    }
    spawn_transcription(state.data_dir.clone(), state.scripts_dir.clone(), session_id);
    Ok(())
}

#[tauri::command]
fn delete_session(state: State<AppState>, session_id: String) -> Result<(), String> {
    let d = state.data_dir.join("sessions").join(&session_id);
    if d.exists() {
        fs::remove_dir_all(&d).map_err(|e| e.to_string())?;
    }
    let settings = load_settings_inner(&state.data_dir);
    if settings.auto_sync_rule_file {
        let _ = run_style_cli(&state.data_dir, &state.scripts_dir, Some(&settings.rule_export_path));
    }
    Ok(())
}

#[tauri::command]
fn get_style_profile(state: State<AppState>) -> Result<Value, String> {
    let settings = load_settings_inner(&state.data_dir);
    let mut res = run_style_cli(&state.data_dir, &state.scripts_dir, None)?;
    res["rule_export_path"] = json!(settings.rule_export_path);
    res["rule_file_exists"] = json!(Path::new(&settings.rule_export_path).exists());
    Ok(res)
}

#[tauri::command]
fn sync_style_profile(state: State<AppState>) -> Result<Value, String> {
    let settings = load_settings_inner(&state.data_dir);
    let mut res = run_style_cli(&state.data_dir, &state.scripts_dir, Some(&settings.rule_export_path))?;
    res["rule_export_path"] = json!(settings.rule_export_path);
    res["rule_file_exists"] = json!(Path::new(&settings.rule_export_path).exists());
    Ok(res)
}

#[tauri::command]
async fn deep_refine_style(state: State<'_, AppState>) -> Result<Value, String> {
    let settings = load_settings_inner(&state.data_dir);
    if settings.deepseek_api_key.trim().is_empty() {
        return Err("请先在右上角设置里填入 DeepSeek API Key".to_string());
    }

    let sessions_dir = state.data_dir.join("sessions");
    let mut samples: Vec<(String, String, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let d = entry.path();
            if !d.is_dir() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(d.join("meta.json")) else { continue };
            let Ok(meta) = serde_json::from_str::<SessionMeta>(&raw) else { continue };
            if meta.status != "done" {
                continue;
            }
            let tr = fs::read_to_string(d.join("transcript.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or_else(|| json!({}));
            let text = tr["edited_text"]
                .as_str()
                .or_else(|| tr["text"].as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if text.chars().count() >= 40 {
                samples.push((meta.created_at, meta.topic_title, text));
            }
        }
    }
    if samples.is_empty() {
        return Err("还没有已转写完成的录音语料，先录一段再提炼吧".to_string());
    }
    samples.sort_by(|a, b| b.0.cmp(&a.0));
    samples.truncate(6);

    let corpus = samples
        .iter()
        .enumerate()
        .map(|(i, (_, title, text))| {
            let clipped: String = text.chars().take(2400).collect();
            format!("### 语料 {}：{title}\n{clipped}", i + 1)
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");

    let sys = "你是顶级的中文口播语言风格分析师。请根据用户真实录音的原始逐字稿，精准提炼其真实口播人格和写作铁律，输出简洁、可执行、无空话的 Markdown（不要写一级/二级标题，从三级标题 ### 开始），所有结论必须引用用户原话作证。";
    let usr = format!(
        "请基于以下 {} 期真实录音逐字稿，提炼本人的个人口播风格，包含：\n\
        ### 1. 思维切入与展开路径\n\
        ### 2. 情绪底色与说话身段（及绝对不会说的油腻/AI词）\n\
        ### 3. 独特表达习惯与比喻手感\n\
        ### 4. 给 AI 替我写稿时的 5 条最高优先级铁律\n\n\
        真实录音逐字稿如下：\n\n{corpus}",
        samples.len()
    );

    let refined = call_deepseek(&settings, sys, &usr, 0.5).await?;
    let ai_file = state.data_dir.join("ai_style_profile.md");
    fs::write(&ai_file, refined.trim()).map_err(|e| e.to_string())?;

    let mut res = run_style_cli(&state.data_dir, &state.scripts_dir, Some(&settings.rule_export_path))?;
    res["rule_export_path"] = json!(settings.rule_export_path);
    res["rule_file_exists"] = json!(Path::new(&settings.rule_export_path).exists());
    Ok(res)
}

/* ==================== LOCAL AUDIO RANGE SERVER ==================== */

async fn start_audio_server(data_dir: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind audio server");
    let port = listener.local_addr().unwrap().port();
    let shared_dir = Arc::new(data_dir);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { continue };
            let dir = Arc::clone(&shared_dir);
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
                let meta: Option<SessionMeta> = fs::read_to_string(sdir.join("meta.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok());
                let audio_path = meta
                    .map(|m| sdir.join(m.audio_file))
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| sdir.join("audio_16k.wav"));

                let Ok(mut file) = fs::File::open(&audio_path) else {
                    let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                };
                let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
                let ext = audio_path.extension().and_then(|s| s.to_str()).unwrap_or("webm").to_lowercase();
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

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let audio_port = rt.block_on(start_audio_server(data_dir.clone()));
    // Keep runtime alive in background for audio server
    std::thread::spawn(move || {
        rt.block_on(std::future::pending::<()>());
    });

    tauri::Builder::default()
        .setup(move |app| {
            let scripts_dir = resolve_scripts_dir(app.handle());
            app.manage(AppState {
                data_dir,
                scripts_dir,
                audio_port,
                recent_titles: RwLock::new(Vec::new()),
                settings_lock: RwLock::new(()),
            });

            // 构建标准 macOS 菜单栏（确保 ⌘C / ⌘V / ⌘X / ⌘A / ⌘Z / ⌘Q 等系统快捷键原生可用）
            let handle = app.handle();
            let app_menu = Submenu::with_items(
                handle,
                "口播练声室",
                true,
                &[
                    &PredefinedMenuItem::about(handle, Some("关于口播练声室"), None)?,
                    &PredefinedMenuItem::separator(handle)?,
                    &PredefinedMenuItem::hide(handle, Some("隐藏口播练声室"))?,
                    &PredefinedMenuItem::hide_others(handle, Some("隐藏其他"))?,
                    &PredefinedMenuItem::show_all(handle, Some("全部显示"))?,
                    &PredefinedMenuItem::separator(handle)?,
                    &PredefinedMenuItem::quit(handle, Some("退出口播练声室"))?,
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

            // 使用 tauri.conf.json 的原生 NSVisualEffectView (BehindWindow · hudWindow)，
            // 确保整窗（含设置/练声/记录各页）实时透出背后的桌面壁纸与其他窗口内容。
            NATIVE_GLASS_ACTIVE.store(true, Ordering::Relaxed);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            get_system_appearance,
            check_for_updates,
            open_external_url,
            save_settings,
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
