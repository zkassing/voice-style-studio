use futures_util::StreamExt;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateProgress {
    pub active: bool,
    pub stage: String, // "idle" | "connecting" | "downloading" | "extracting" | "installing" | "restarting" | "error" | "cancelled"
    pub version: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub speed_bps: u64,
    pub error: String,
}

pub struct UpdateManager {
    pub progress: RwLock<UpdateProgress>,
    pub cancel_flag: AtomicBool,
}

impl UpdateManager {
    pub fn new() -> Self {
        Self {
            progress: RwLock::new(UpdateProgress {
                stage: "idle".to_string(),
                ..Default::default()
            }),
            cancel_flag: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> UpdateProgress {
        self.progress.read().clone()
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

fn is_allowed_update_url(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("https://github.com/")
        || u.starts_with("https://objects.githubusercontent.com/")
        || u.starts_with("https://release-assets.githubusercontent.com/")
}

#[cfg(target_os = "macos")]
fn find_extracted_app(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.extension().and_then(|s| s.to_str()) == Some("app") {
            return Some(p);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn current_app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    for anc in exe.ancestors() {
        if anc.extension().and_then(|s| s.to_str()) == Some("app") {
            return Some(anc.to_path_buf());
        }
    }
    None
}

pub async fn download_and_install(
    app_handle: tauri::AppHandle,
    data_dir: PathBuf,
    version: String,
    download_url: String,
    mgr: Arc<UpdateManager>,
) {
    let set_err = |msg: String| {
        let mut p = mgr.progress.write();
        p.active = false;
        p.stage = "error".to_string();
        p.error = msg;
    };

    if !is_allowed_update_url(&download_url) {
        set_err("更新包地址无效，仅允许从官方 GitHub Releases 更新".to_string());
        return;
    }

    mgr.cancel_flag.store(false, Ordering::SeqCst);
    {
        let mut p = mgr.progress.write();
        *p = UpdateProgress {
            active: true,
            stage: "connecting".to_string(),
            version: version.clone(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            speed_bps: 0,
            error: String::new(),
        };
    }

    let updates_root = data_dir.join("updates");
    let work_dir = updates_root.join(format!("v{}_{}", version, std::process::id()));
    if let Err(e) = fs::create_dir_all(&work_dir) {
        set_err(format!("无法创建更新缓存目录: {e}"));
        return;
    }

    let ext = if cfg!(target_os = "windows") { "exe" } else { "zip" };
    let part_path = work_dir.join(format!("package.{ext}.part"));
    let final_pkg = work_dir.join(format!("package.{ext}"));

    let client = match reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            set_err(format!("初始化下载客户端失败: {e}"));
            return;
        }
    };

    let resp = match client
        .get(download_url.trim())
        .header("User-Agent", format!("kaikoulian/{}", env!("CARGO_PKG_VERSION")))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            set_err(format!("下载更新包失败（状态码 {}）", r.status()));
            return;
        }
        Err(e) => {
            set_err(format!("连接更新服务器失败: {e}"));
            return;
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
            set_err(format!("创建更新缓存文件失败: {e}"));
            return;
        }
    };

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let started = Instant::now();

    while let Some(chunk_res) = stream.next().await {
        if mgr.cancel_flag.load(Ordering::SeqCst) {
            drop(file);
            let _ = fs::remove_dir_all(&work_dir);
            let mut p = mgr.progress.write();
            p.active = false;
            p.stage = "cancelled".to_string();
            return;
        }
        match chunk_res {
            Ok(chunk) => {
                if let Err(e) = file.write_all(&chunk) {
                    set_err(format!("写入更新文件失败: {e}"));
                    return;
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
                drop(file);
                let _ = fs::remove_dir_all(&work_dir);
                set_err(format!("下载中断: {e}"));
                return;
            }
        }
    }

    let _ = file.flush();
    drop(file);

    if downloaded < 1024 * 1024 {
        let _ = fs::remove_dir_all(&work_dir);
        set_err("下载的安装包不完整，请重试".to_string());
        return;
    }

    if let Err(e) = fs::rename(&part_path, &final_pkg) {
        set_err(format!("保存更新包失败: {e}"));
        return;
    }

    #[cfg(target_os = "macos")]
    {
        {
            let mut p = mgr.progress.write();
            p.stage = "extracting".to_string();
            p.percent = 100.0;
        }
        let extract_dir = work_dir.join("extracted");
        let _ = fs::create_dir_all(&extract_dir);

        let ditto_res = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&final_pkg)
            .arg(&extract_dir)
            .output();
        match ditto_res {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                set_err(format!("解压更新包失败: {}", err.trim()));
                return;
            }
            Err(e) => {
                set_err(format!("调用解压工具失败: {e}"));
                return;
            }
        }

        let Some(new_app) = find_extracted_app(&extract_dir) else {
            set_err("更新包中未找到应用程序文件".to_string());
            return;
        };

        let new_app_name = new_app
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("开口练.app")
            .to_string();

        let target_app = current_app_bundle_path()
            .and_then(|cur| {
                // Keep same parent folder (e.g. /Applications), using the new bundle name if renamed
                cur.parent().map(|parent| parent.join(&new_app_name))
            })
            .unwrap_or_else(|| PathBuf::from("/Applications").join(&new_app_name));

        let old_app = current_app_bundle_path().unwrap_or_else(|| target_app.clone());

        {
            let mut p = mgr.progress.write();
            p.stage = "installing".to_string();
        }

        let pid = std::process::id().to_string();
        let script = r#"
PID="$1"
NEW_APP="$2"
TARGET_APP="$3"
OLD_APP="$4"
WORK_DIR="$5"

# Wait for running app to exit cleanly
i=0
while kill -0 "$PID" 2>/dev/null && [ $i -lt 75 ]; do
  sleep 0.2
  i=$((i + 1))
done

STAGING="${TARGET_APP}.updating"
rm -rf "$STAGING"
if /usr/bin/ditto "$NEW_APP" "$STAGING"; then
  rm -rf "$OLD_APP" "$TARGET_APP"
  mv "$STAGING" "$TARGET_APP"
  /usr/bin/xattr -dr com.apple.quarantine "$TARGET_APP" 2>/dev/null || true
  /usr/bin/open -n "$TARGET_APP"
fi
rm -rf "$WORK_DIR"
"#;

        if let Err(e) = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .arg("sh")
            .arg(&pid)
            .arg(&new_app)
            .arg(&target_app)
            .arg(&old_app)
            .arg(&work_dir)
            .spawn()
        {
            set_err(format!("启动自动替换程序失败: {e}"));
            return;
        }

        {
            let mut p = mgr.progress.write();
            p.stage = "restarting".to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        app_handle.exit(0);
    }

    #[cfg(target_os = "windows")]
    {
        {
            let mut p = mgr.progress.write();
            p.stage = "installing".to_string();
            p.percent = 100.0;
        }

        let pid = std::process::id();
        let cur_exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let ps_path = work_dir.join("apply_update.ps1");
        let ps_script = format!(
            r#"
$pidToWait = {pid}
$installer = '{installer}'
$exePath = '{exe}'
$workDir = '{work}'

for ($i = 0; $i -lt 60; $i++) {{
  if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}
  Start-Sleep -Milliseconds 250
}}

Start-Process -FilePath $installer -ArgumentList '/S' -Wait
Start-Sleep -Milliseconds 600
if ($exePath -and (Test-Path $exePath)) {{
  Start-Process -FilePath $exePath
}} else {{
  $fallback = Join-Path $env:LOCALAPPDATA '开口练\开口练.exe'
  if (Test-Path $fallback) {{ Start-Process -FilePath $fallback }}
}}
Remove-Item -Path $workDir -Recurse -Force -ErrorAction SilentlyContinue
"#,
            pid = pid,
            installer = final_pkg.to_string_lossy().replace('\'', "''"),
            exe = cur_exe.replace('\'', "''"),
            work = work_dir.to_string_lossy().replace('\'', "''"),
        );

        if let Err(e) = fs::write(&ps_path, ps_script) {
            set_err(format!("写入更新脚本失败: {e}"));
            return;
        }

        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&ps_path)
        .creation_flags(0x0800_0000);

        if let Err(e) = cmd.spawn() {
            set_err(format!("启动自动安装程序失败: {e}"));
            return;
        }

        {
            let mut p = mgr.progress.write();
            p.stage = "restarting".to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        app_handle.exit(0);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app_handle;
        set_err("当前系统暂不支持应用内自动替换，请手动安装新版本".to_string());
    }
}
