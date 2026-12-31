use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use reqwest::Client;
use serde_json::Value;
use sha1::{Digest, Sha1};
use tokio::sync::Semaphore;

use crate::models::{DetectedJava, DownloadProgress};

const JAVA_MANIFEST_URL: &str =
    "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique_part_path(dest: &Path) -> PathBuf {
    let uid = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", uid));
    dest.with_file_name(name)
}

/// Quick 100ms sanity check that a downloaded Java Runtime actually boots (catches corrupted DLLs
/// such as `jimage.dll` or incomplete extractions and triggers automatic self-repair!).
fn verify_java_executable_works(java_exe: &Path) -> bool {
    if !java_exe.exists() {
        return false;
    }
    let mut cmd = Command::new(java_exe);
    cmd.arg("-version");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn file_sha1(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let mut hasher = Sha1::new();
    hasher.update(&bytes);
    Some(hex::encode(hasher.finalize()))
}

pub async fn download_file_verified(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_sha1: Option<&str>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Download cancelled.".to_string());
    }

    if dest.exists() {
        match expected_sha1 {
            None => return Ok(()),
            Some(exp) => {
                if file_sha1(dest).as_deref() == Some(exp) {
                    return Ok(());
                }
            }
        }
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create dir: {}", e))?;
    }

    let mut last_err = String::new();
    for attempt in 1..=3 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled.".to_string());
        }
        match client
            .get(url)
            .header("User-Agent", "MCLauncherRS/1.0.0")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(bytes) => {
                    if let Some(exp) = expected_sha1 {
                        let mut hasher = Sha1::new();
                        hasher.update(&bytes);
                        let actual = hex::encode(hasher.finalize());
                        if actual != exp {
                            last_err = format!("SHA-1 mismatch for {}", dest.display());
                            continue;
                        }
                    }
                    let tmp = unique_part_path(dest);
                    fs::write(&tmp, &bytes)
                        .map_err(|e| format!("Failed writing {}: {}", dest.display(), e))?;
                    if dest.exists() {
                        let _ = fs::remove_file(dest);
                    }
                    fs::rename(&tmp, dest)
                        .map_err(|e| format!("Failed finalizing {}: {}", dest.display(), e))?;
                    return Ok(());
                }
                Err(e) => last_err = format!("Read error {}: {}", url, e),
            },
            Ok(resp) => last_err = format!("HTTP {} for {}", resp.status(), url),
            Err(e) => last_err = format!("Network error {}: {}", url, e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(attempt * 350)).await;
    }

    Err(last_err)
}

pub async fn ensure_java_runtime<F>(
    client: &Client,
    game_dir: &Path,
    version_id: &str,
    component: &str,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<PathBuf, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let initial_dir = game_dir.join("runtime").join(component);
    let initial_exe = initial_dir.join("bin").join("java.exe");
    let initial_marker = initial_dir.join(".complete");
    if initial_exe.exists() && initial_marker.exists() && verify_java_executable_works(&initial_exe) {
        return Ok(initial_exe);
    }
    let _ = fs::remove_file(&initial_marker);

    on_progress(DownloadProgress {
        version_id: version_id.to_string(),
        phase: "java".to_string(),
        message: format!("Fetching Mojang Java manifest ({})...", component),
        percent: 0.0,
    });

    let manifest: Value = client
        .get(JAVA_MANIFEST_URL)
        .header("User-Agent", "MCLauncherRS/1.0.0")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Mojang Java manifest: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid Java manifest JSON: {}", e))?;

    let platform_key = if cfg!(target_arch = "aarch64") {
        "windows-arm64"
    } else if cfg!(target_arch = "x86") {
        "windows-x86"
    } else {
        "windows-x64"
    };

    let mut resolved_component = component.to_string();
    let mut entry_opt = manifest
        .get(platform_key)
        .and_then(|p| p.get(component))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first());

    if entry_opt.is_none() {
        entry_opt = manifest
            .get("windows-x64")
            .and_then(|p| p.get(component))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first());
    }
    if entry_opt.is_none() {
        resolved_component = "java-runtime-delta".to_string();
        entry_opt = manifest
            .get("windows-x64")
            .and_then(|p| p.get("java-runtime-delta"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first());
    }

    let runtime_root = game_dir.join("runtime").join(&resolved_component);
    let runtime_exe = runtime_root.join("bin").join("java.exe");
    let runtime_marker = runtime_root.join(".complete");
    if runtime_exe.exists() && runtime_marker.exists() && verify_java_executable_works(&runtime_exe) {
        return Ok(runtime_exe);
    }
    let _ = fs::remove_file(&runtime_marker);

    let files_url = entry_opt
        .and_then(|e| e.get("manifest"))
        .and_then(|m| m.get("url"))
        .and_then(|u| u.as_str())
        .ok_or_else(|| format!("No Mojang Java runtime found for '{}'", component))?;

    let files_json: Value = client
        .get(files_url)
        .header("User-Agent", "MCLauncherRS/1.0.0")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Java file list: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid Java file list JSON: {}", e))?;

    let files_obj = files_json
        .get("files")
        .and_then(|f| f.as_object())
        .ok_or("Java file list missing 'files' map")?;

    fs::create_dir_all(&runtime_root).map_err(|e| e.to_string())?;

    let mut tasks: Vec<(String, PathBuf, Option<String>)> = Vec::new();
    for (rel_path, info) in files_obj {
        let dest = runtime_root.join(rel_path);
        match info.get("type").and_then(|t| t.as_str()) {
            Some("directory") => {
                let _ = fs::create_dir_all(&dest);
            }
            Some("file") => {
                if let Some(url) = info
                    .get("downloads")
                    .and_then(|d| d.get("raw"))
                    .and_then(|r| r.get("url"))
                    .and_then(|u| u.as_str())
                {
                    let sha1 = info
                        .get("downloads")
                        .and_then(|d| d.get("raw"))
                        .and_then(|r| r.get("sha1"))
                        .and_then(|s| s.as_str())
                        .map(|s| s.to_string());
                    tasks.push((url.to_string(), dest, sha1));
                }
            }
            _ => {}
        }
    }

    let total = tasks.len().max(1);
    let done = Arc::new(AtomicUsize::new(0));
    let sem = Arc::new(Semaphore::new(12));
    let mut handles = Vec::with_capacity(tasks.len());

    for (url, dest, sha1) in tasks {
        let client = client.clone();
        let cancel = cancel.clone();
        let done = done.clone();
        let sem = sem.clone();
        let on_progress = on_progress.clone();
        let vid = version_id.to_string();
        let comp = resolved_component.clone();

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.map_err(|_| "Semaphore closed".to_string())?;
            download_file_verified(&client, &url, &dest, sha1.as_deref(), &cancel).await?;
            let current = done.fetch_add(1, Ordering::Relaxed) + 1;
            if current % 4 == 0 || current == total {
                on_progress(DownloadProgress {
                    version_id: vid,
                    phase: "java".to_string(),
                    message: format!("Downloading Java ({}) — {}/{}", comp, current, total),
                    percent: (current as f32) / (total as f32),
                });
            }
            Ok::<(), String>(())
        }));
    }

    for h in handles {
        h.await.map_err(|e| format!("Task join error: {}", e))??;
    }

    if !runtime_exe.exists() {
        return Err(format!("Java binary missing at {}", runtime_exe.display()));
    }
    if !verify_java_executable_works(&runtime_exe) {
        return Err(format!(
            "Java runtime at {} failed integrity check. Please retry or check antivirus.",
            runtime_exe.display()
        ));
    }
    let _ = fs::write(&runtime_marker, chrono::Utc::now().to_rfc3339());
    Ok(runtime_exe)
}

pub fn detect_local_javas(game_dir: &Path) -> Vec<DetectedJava> {
    let mut candidates = HashSet::new();

    let managed = game_dir.join("runtime");
    if let Ok(entries) = fs::read_dir(&managed) {
        for e in entries.flatten() {
            let exe = e.path().join("bin").join("java.exe");
            if exe.exists() {
                candidates.insert(exe);
            }
        }
    }

    if let Ok(jh) = std::env::var("JAVA_HOME") {
        let exe = PathBuf::from(jh).join("bin").join("java.exe");
        if exe.exists() {
            candidates.insert(exe);
        }
    }

    for root in [
        r"C:\Program Files\Java",
        r"C:\Program Files\Eclipse Adoptium",
        r"C:\Program Files\Microsoft",
        r"C:\Program Files\Zulu",
    ] {
        if let Ok(entries) = fs::read_dir(root) {
            for e in entries.flatten() {
                let exe = e.path().join("bin").join("java.exe");
                if exe.exists() {
                    candidates.insert(exe);
                }
            }
        }
    }

    let mut out = Vec::new();
    for exe in candidates {
        let mut cmd = Command::new(&exe);
        cmd.arg("-version");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let version = match cmd.output() {
            Ok(o) => {
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stderr),
                    String::from_utf8_lossy(&o.stdout)
                );
                combined
                    .split('"')
                    .nth(1)
                    .unwrap_or("Unknown")
                    .to_string()
            }
            Err(_) => "Unknown".to_string(),
        };
        out.push(DetectedJava {
            path: exe.to_string_lossy().to_string(),
            version,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}
