use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use reqwest::Client;
use serde_json::Value;
use tokio::sync::Semaphore;
use zip::ZipArchive;

use crate::java_runtime::{download_file_verified, ensure_java_runtime};
use crate::models::{DownloadProgress, Settings};
use crate::versions::get_or_fetch_version_json;

pub fn evaluate_rules(rules: Option<&Vec<Value>>, features: &HashMap<&str, bool>) -> bool {
    let rules = match rules {
        Some(r) if !r.is_empty() => r,
        _ => return true,
    };

    let mut allowed = false;
    for rule in rules {
        let mut matched = true;

        if let Some(os_obj) = rule.get("os").and_then(|o| o.as_object()) {
            if let Some(name) = os_obj.get("name").and_then(|n| n.as_str()) {
                if name != "windows" {
                    matched = false;
                }
            }
            if matched {
                if let Some(arch) = os_obj.get("arch").and_then(|a| a.as_str()) {
                    let is_64 = cfg!(target_arch = "x86_64");
                    let is_32 = cfg!(target_arch = "x86");
                    let is_arm = cfg!(target_arch = "aarch64");
                    if arch == "x86" && !is_32 {
                        matched = false;
                    } else if (arch == "x64" || arch == "x86_64") && !is_64 {
                        matched = false;
                    } else if arch == "arm64" && !is_arm {
                        matched = false;
                    }
                }
            }
        }

        if matched {
            if let Some(feat_obj) = rule.get("features").and_then(|f| f.as_object()) {
                for (k, v) in feat_obj {
                    let expected = v.as_bool().unwrap_or(false);
                    let actual = *features.get(k.as_str()).unwrap_or(&false);
                    if actual != expected {
                        matched = false;
                        break;
                    }
                }
            }
        }

        if matched {
            allowed = rule.get("action").and_then(|a| a.as_str()) == Some("allow");
        }
    }
    allowed
}

fn maven_name_to_rel_path(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group_path = parts[0].replace('.', "/");
    let artifact = parts[1];
    let version = parts[2];
    let suffix = if parts.len() >= 4 {
        format!("-{}", parts[3])
    } else {
        String::new()
    };
    Some(format!(
        "{}/{}/{}/{}-{}{}.jar",
        group_path, artifact, version, artifact, version, suffix
    ))
}

pub struct ResolvedLibraries {
    pub downloads: Vec<(String, PathBuf, Option<String>)>,
    pub classpath: Vec<PathBuf>,
    pub native_jars: Vec<(PathBuf, Vec<String>)>,
}

pub fn resolve_libraries(version_json: &Value, game_dir: &Path) -> ResolvedLibraries {
    let libs_dir = game_dir.join("libraries");
    let mut downloads = Vec::new();
    let mut classpath = Vec::new();
    let mut native_jars = Vec::new();
    let mut seen_cp = HashSet::new();
    let empty_features = HashMap::new();
    let arch_bits = if cfg!(target_arch = "x86") { "32" } else { "64" };

    if let Some(libs) = version_json.get("libraries").and_then(|l| l.as_array()) {
        for lib in libs {
            let rules = lib.get("rules").and_then(|r| r.as_array());
            if !evaluate_rules(rules, &empty_features) {
                continue;
            }

            // Main artifact
            if let Some(artifact) = lib.get("downloads").and_then(|d| d.get("artifact")) {
                if let (Some(rel), Some(url)) = (
                    artifact.get("path").and_then(|p| p.as_str()),
                    artifact.get("url").and_then(|u| u.as_str()),
                ) {
                    let dest = libs_dir.join(rel);
                    let sha1 = artifact
                        .get("sha1")
                        .and_then(|s| s.as_str())
                        .map(|s| s.to_string());
                    downloads.push((url.to_string(), dest.clone(), sha1));
                    if seen_cp.insert(dest.clone()) {
                        classpath.push(dest);
                    }
                }
            } else if lib.get("downloads").is_none() {
                if let Some(name) = lib.get("name").and_then(|n| n.as_str()) {
                    if let Some(rel) = maven_name_to_rel_path(name) {
                        let base = lib
                            .get("url")
                            .and_then(|u| u.as_str())
                            .unwrap_or("https://libraries.minecraft.net/");
                        let base_trimmed = base.trim_end_matches('/');
                        let dest = libs_dir.join(&rel);
                        downloads.push((format!("{}/{}", base_trimmed, rel), dest.clone(), None));
                        if seen_cp.insert(dest.clone()) {
                            classpath.push(dest);
                        }
                    }
                }
            }

            // Windows natives classifier (<= 1.18.2)
            if let Some(win_key_raw) = lib
                .get("natives")
                .and_then(|n| n.get("windows"))
                .and_then(|w| w.as_str())
            {
                let key = win_key_raw.replace("${arch}", arch_bits);
                if let Some(classifier) = lib
                    .get("downloads")
                    .and_then(|d| d.get("classifiers"))
                    .and_then(|c| c.get(&key))
                {
                    if let (Some(rel), Some(url)) = (
                        classifier.get("path").and_then(|p| p.as_str()),
                        classifier.get("url").and_then(|u| u.as_str()),
                    ) {
                        let dest = libs_dir.join(rel);
                        let sha1 = classifier
                            .get("sha1")
                            .and_then(|s| s.as_str())
                            .map(|s| s.to_string());
                        let excludes: Vec<String> = lib
                            .get("extract")
                            .and_then(|e| e.get("exclude"))
                            .and_then(|x| x.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_else(|| vec!["META-INF/".to_string()]);
                        downloads.push((url.to_string(), dest.clone(), sha1));
                        native_jars.push((dest, excludes));
                    }
                }
            }
        }
    }

    ResolvedLibraries {
        downloads,
        classpath,
        native_jars,
    }
}

pub fn extract_natives(native_jars: &[(PathBuf, Vec<String>)], natives_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(natives_dir).map_err(|e| format!("Failed creating natives dir: {}", e))?;

    for (jar_path, excludes) in native_jars {
        if !jar_path.exists() {
            continue;
        }
        let file = fs::File::open(jar_path)
            .map_err(|e| format!("Failed opening native jar {}: {}", jar_path.display(), e))?;
        let mut archive = ZipArchive::new(file)
            .map_err(|e| format!("Invalid zip {}: {}", jar_path.display(), e))?;

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().replace('\\', "/");
            if name.starts_with("META-INF/") || excludes.iter().any(|ex| name.starts_with(ex)) {
                continue;
            }
            // Safe path check against Zip Slip
            let Some(enclosed) = entry.enclosed_name() else {
                continue;
            };
            let out_path = natives_dir.join(enclosed);
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            fs::write(&out_path, &buf).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub async fn install_version<F>(
    client: &Client,
    game_dir: &Path,
    version_id: &str,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<Value, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let emit = |phase: &str, msg: String, pct: f32| {
        on_progress(DownloadProgress {
            version_id: version_id.to_string(),
            phase: phase.to_string(),
            message: msg,
            percent: pct.clamp(0.0, 1.0),
        });
    };

    emit("metadata", format!("Fetching metadata for {}...", version_id), 0.02);
    let version_json = get_or_fetch_version_json(client, game_dir, version_id).await?;

    // 1. Client JAR
    let client_dl = version_json
        .get("downloads")
        .and_then(|d| d.get("client"))
        .ok_or_else(|| format!("Version {} has no client download entry.", version_id))?;
    let client_url = client_dl
        .get("url")
        .and_then(|u| u.as_str())
        .ok_or("Missing client URL")?;
    let client_sha1 = client_dl.get("sha1").and_then(|s| s.as_str());
    let client_jar = game_dir
        .join("versions")
        .join(version_id)
        .join(format!("{}.jar", version_id));

    emit("client", format!("Downloading Minecraft {} client...", version_id), 0.08);
    download_file_verified(client, client_url, &client_jar, client_sha1, &cancel).await?;

    // 2. Libraries + Natives
    let resolved = resolve_libraries(&version_json, game_dir);
    let lib_total = resolved.downloads.len().max(1);
    let lib_done = Arc::new(AtomicUsize::new(0));
    let sem = Arc::new(Semaphore::new(12));

    emit(
        "libraries",
        format!("Downloading libraries (0/{})...", lib_total),
        0.15,
    );

    let mut handles = Vec::with_capacity(resolved.downloads.len());
    for (url, dest, sha1) in resolved.downloads {
        let client = client.clone();
        let cancel = cancel.clone();
        let lib_done = lib_done.clone();
        let sem = sem.clone();
        let on_progress = on_progress.clone();
        let vid = version_id.to_string();

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.map_err(|_| "Semaphore closed".to_string())?;
            download_file_verified(&client, &url, &dest, sha1.as_deref(), &cancel).await?;
            let cur = lib_done.fetch_add(1, Ordering::Relaxed) + 1;
            let pct = 0.15 + 0.30 * (cur as f32 / lib_total as f32);
            on_progress(DownloadProgress {
                version_id: vid,
                phase: "libraries".to_string(),
                message: format!("Downloading libraries ({}/{})", cur, lib_total),
                percent: pct,
            });
            Ok::<(), String>(())
        }));
    }
    for h in handles {
        h.await.map_err(|e| format!("Library task error: {}", e))??;
    }

    if !resolved.native_jars.is_empty() {
        emit("natives", "Extracting Windows native libraries...".to_string(), 0.46);
        let natives_dir = game_dir.join("versions").join(version_id).join("natives");
        extract_natives(&resolved.native_jars, &natives_dir)?;
    }

    // 3. Assets Index + Asset Objects
    if let Some(asset_idx) = version_json.get("assetIndex") {
        if let (Some(idx_id), Some(idx_url)) = (
            asset_idx.get("id").and_then(|x| x.as_str()),
            asset_idx.get("url").and_then(|x| x.as_str()),
        ) {
            let idx_sha1 = asset_idx.get("sha1").and_then(|x| x.as_str());
            let idx_path = game_dir
                .join("assets")
                .join("indexes")
                .join(format!("{}.json", idx_id));
            emit("assets", format!("Downloading asset index ({})...", idx_id), 0.48);
            download_file_verified(client, idx_url, &idx_path, idx_sha1, &cancel).await?;

            let idx_raw = fs::read_to_string(&idx_path).map_err(|e| e.to_string())?;
            let idx_json: Value = serde_json::from_str(&idx_raw).map_err(|e| e.to_string())?;

            if let Some(objects) = idx_json.get("objects").and_then(|o| o.as_object()) {
                let mut unique_hashes = HashSet::new();
                for obj in objects.values() {
                    if let Some(h) = obj.get("hash").and_then(|x| x.as_str()) {
                        if h.len() >= 2 {
                            unique_hashes.insert(h.to_string());
                        }
                    }
                }

                let total_assets = unique_hashes.len().max(1);
                let done_assets = Arc::new(AtomicUsize::new(0));
                let asset_sem = Arc::new(Semaphore::new(16));
                let mut asset_handles = Vec::with_capacity(unique_hashes.len());

                emit(
                    "assets",
                    format!("Verifying & downloading assets (0/{})...", total_assets),
                    0.50,
                );

                for hash in unique_hashes {
                    let prefix = hash[0..2].to_string();
                    let url = format!("https://resources.download.minecraft.net/{}/{}", prefix, hash);
                    let dest = game_dir.join("assets").join("objects").join(&prefix).join(&hash);
                    let client = client.clone();
                    let cancel = cancel.clone();
                    let done_assets = done_assets.clone();
                    let asset_sem = asset_sem.clone();
                    let on_progress = on_progress.clone();
                    let vid = version_id.to_string();

                    asset_handles.push(tokio::spawn(async move {
                        let _permit = asset_sem
                            .acquire()
                            .await
                            .map_err(|_| "Semaphore closed".to_string())?;
                        download_file_verified(&client, &url, &dest, Some(&hash), &cancel).await?;
                        let cur = done_assets.fetch_add(1, Ordering::Relaxed) + 1;
                        if cur % 12 == 0 || cur == total_assets {
                            let pct = 0.50 + 0.35 * (cur as f32 / total_assets as f32);
                            on_progress(DownloadProgress {
                                version_id: vid,
                                phase: "assets".to_string(),
                                message: format!("Downloading assets ({}/{})", cur, total_assets),
                                percent: pct,
                            });
                        }
                        Ok::<(), String>(())
                    }));
                }

                for h in asset_handles {
                    h.await.map_err(|e| format!("Asset task error: {}", e))??;
                }

                // Materialize virtual / pre-1.6 legacy assets if needed
                let is_virtual = idx_json.get("virtual").and_then(|v| v.as_bool()).unwrap_or(false);
                let map_res = idx_json
                    .get("map_to_resources")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if is_virtual || map_res {
                    let vroot = if map_res {
                        game_dir.join("resources")
                    } else {
                        game_dir.join("assets").join("virtual").join(idx_id)
                    };
                    for (vpath, obj) in objects {
                        if let Some(h) = obj.get("hash").and_then(|x| x.as_str()) {
                            if h.len() >= 2 {
                                let src = game_dir
                                    .join("assets")
                                    .join("objects")
                                    .join(&h[0..2])
                                    .join(h);
                                let dst = vroot.join(vpath);
                                if src.exists() && !dst.exists() {
                                    if let Some(p) = dst.parent() {
                                        let _ = fs::create_dir_all(p);
                                    }
                                    let _ = fs::copy(&src, &dst);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Provision Mojang Java Runtime if Auto mode
    if settings.java_mode != "custom" {
        let comp = version_json
            .get("javaVersion")
            .and_then(|j| j.get("component"))
            .and_then(|c| c.as_str())
            .unwrap_or("jre-legacy");
        let inner_cb = on_progress.clone();
        let mapped = Arc::new(move |p: DownloadProgress| {
            inner_cb(DownloadProgress {
                version_id: p.version_id,
                phase: p.phase,
                message: p.message,
                percent: 0.85 + 0.14 * p.percent,
            });
        });
        ensure_java_runtime(client, game_dir, version_id, comp, cancel, mapped).await?;
    }

    emit("done", format!("Minecraft {} is ready.", version_id), 1.0);
    Ok(version_json)
}
