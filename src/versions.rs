use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::models::{VersionCatalog, VersionInfo};
use crate::store::app_data_dir;

pub const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteManifest {
    pub latest: LatestVersions,
    pub versions: Vec<RemoteVersionEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteVersionEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub version_type: String,
    pub url: String,
    #[serde(rename = "releaseTime")]
    pub release_time: String,
}

fn cache_path() -> PathBuf {
    app_data_dir().join("version-manifest-cache.json")
}

fn read_disk_cache() -> Option<RemoteManifest> {
    let raw = fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_disk_cache(manifest: &RemoteManifest) {
    if let Ok(json) = serde_json::to_string(manifest) {
        let _ = fs::write(cache_path(), json);
    }
}

pub async fn fetch_remote_manifest(client: &Client) -> Result<RemoteManifest, String> {
    let resp = client
        .get(MANIFEST_URL)
        .header("User-Agent", "VynxClient/1.0.0")
        .send()
        .await
        .map_err(|e| format!("Failed to reach Mojang servers: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Mojang manifest returned HTTP {}", resp.status()));
    }

    let manifest: RemoteManifest = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Mojang manifest JSON: {}", e))?;

    write_disk_cache(&manifest);
    Ok(manifest)
}

struct LocalVersionInfo {
    version_type: String,
    release_time: String,
    installed: bool,
    java_component: Option<String>,
}

fn scan_local_versions(game_dir: &Path) -> HashMap<String, LocalVersionInfo> {
    let mut map = HashMap::new();
    let versions_dir = game_dir.join("versions");
    let entries = match fs::read_dir(&versions_dir) {
        Ok(e) => e,
        Err(_) => return map,
    };

    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let json_path = versions_dir.join(&id).join(format!("{}.json", id));
        let jar_path = versions_dir.join(&id).join(format!("{}.jar", id));
        if !json_path.exists() {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&json_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let inherits = v.get("inheritsFrom").and_then(|x| x.as_str());
                let parent_jar_ok = inherits
                    .map(|p| versions_dir.join(p).join(format!("{}.jar", p)).exists())
                    .unwrap_or(false);
                let version_type = v
                    .get("type")
                    .and_then(|x| x.as_str())
                    .unwrap_or("release")
                    .to_string();
                let release_time = v
                    .get("releaseTime")
                    .or_else(|| v.get("time"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let java_component = v
                    .get("javaVersion")
                    .and_then(|j| j.get("component"))
                    .and_then(|c| c.as_str())
                    .map(|s| s.to_string());
                map.insert(
                    id,
                    LocalVersionInfo {
                        version_type,
                        release_time,
                        installed: jar_path.exists() || parent_jar_ok,
                        java_component,
                    },
                );
            }
        }
    }
    map
}

pub async fn load_version_catalog(client: &Client, game_dir: &Path) -> VersionCatalog {
    let (manifest_opt, offline) = match fetch_remote_manifest(client).await {
        Ok(m) => (Some(m), false),
        Err(_) => (read_disk_cache(), true),
    };

    let local_map = scan_local_versions(game_dir);
    let mut versions = Vec::new();
    let mut seen = HashSet::new();

    let mut latest_release = None;
    let mut latest_snapshot = None;

    if let Some(manifest) = manifest_opt {
        latest_release = Some(manifest.latest.release.clone());
        latest_snapshot = Some(manifest.latest.snapshot.clone());

        for rv in manifest.versions {
            seen.insert(rv.id.clone());
            let local = local_map.get(&rv.id);
            versions.push(VersionInfo {
                is_latest_release: rv.id == manifest.latest.release,
                is_latest_snapshot: rv.id == manifest.latest.snapshot,
                id: rv.id,
                version_type: rv.version_type,
                url: Some(rv.url),
                release_time: rv.release_time,
                installed: local.map(|l| l.installed).unwrap_or(false),
                java_component: local.and_then(|l| l.java_component.clone()),
            });
        }
    }

    for (id, local) in local_map {
        if seen.contains(&id) {
            continue;
        }
        versions.insert(
            0,
            VersionInfo {
                id,
                version_type: local.version_type,
                url: None,
                release_time: local.release_time,
                installed: local.installed,
                is_latest_release: false,
                is_latest_snapshot: false,
                java_component: local.java_component,
            },
        );
    }

    VersionCatalog {
        offline,
        latest_release,
        latest_snapshot,
        versions,
    }
}

pub async fn get_or_fetch_version_json(
    client: &Client,
    game_dir: &Path,
    version_id: &str,
) -> Result<Value, String> {
    let local_path = game_dir
        .join("versions")
        .join(version_id)
        .join(format!("{}.json", version_id));

    if local_path.exists() {
        let raw = fs::read_to_string(&local_path)
            .map_err(|e| format!("Failed to read local {}.json: {}", version_id, e))?;
        return serde_json::from_str(&raw)
            .map_err(|e| format!("Corrupt local {}.json: {}", version_id, e));
    }

    let manifest = match fetch_remote_manifest(client).await {
        Ok(m) => m,
        Err(e) => read_disk_cache().ok_or(e)?,
    };

    let entry = manifest
        .versions
        .into_iter()
        .find(|v| v.id == version_id)
        .ok_or_else(|| format!("Version '{}' not found in Mojang manifest.", version_id))?;

    let resp = client
        .get(&entry.url)
        .header("User-Agent", "VynxClient/1.0.0")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch metadata for {}: {}", version_id, e))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Failed to download metadata for {} (HTTP {})",
            version_id,
            resp.status()
        ));
    }

    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid metadata JSON for {}: {}", version_id, e))?;

    if let Some(parent) = local_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(pretty) = serde_json::to_string_pretty(&json) {
        let _ = fs::write(&local_path, pretty);
    }
    Ok(json)
}

/// Resolves a version JSON including `inheritsFrom` parent chains (Fabric, Forge, OptiFine).
/// Returns `(merged_json, jar_version_id)`.
pub async fn resolve_merged_version_json(
    client: &Client,
    game_dir: &Path,
    version_id: &str,
) -> Result<(Value, String), String> {
    let child = get_or_fetch_version_json(client, game_dir, version_id).await?;
    let Some(parent_id) = child.get("inheritsFrom").and_then(|x| x.as_str()).map(|s| s.to_string()) else {
        return Ok((child, version_id.to_string()));
    };

    let parent = get_or_fetch_version_json(client, game_dir, &parent_id).await?;
    let mut merged = parent.clone();

    // Override top-level identity & mainClass
    if let Some(obj) = merged.as_object_mut() {
        obj.insert("id".to_string(), json!(version_id));
        if let Some(mc) = child.get("mainClass") {
            obj.insert("mainClass".to_string(), mc.clone());
        }
        if let Some(t) = child.get("type") {
            obj.insert("type".to_string(), t.clone());
        }
        if let Some(jv) = child.get("javaVersion") {
            obj.insert("javaVersion".to_string(), jv.clone());
        }
        if let Some(dl) = child.get("downloads") {
            obj.insert("downloads".to_string(), dl.clone());
        }
        if let Some(ai) = child.get("assetIndex") {
            obj.insert("assetIndex".to_string(), ai.clone());
        }

        // Merge libraries: child first (so modloader overrides e.g. ASM/LWJGL win), then parent
        let mut combined_libs = Vec::new();
        let mut seen_ga = HashSet::new();
        if let Some(clibs) = child.get("libraries").and_then(|l| l.as_array()) {
            for lib in clibs {
                if let Some(name) = lib.get("name").and_then(|n| n.as_str()) {
                    let parts: Vec<&str> = name.split(':').collect();
                    if parts.len() >= 2 {
                        let key = if parts.len() >= 4 {
                            format!("{}:{}:{}", parts[0], parts[1], parts[3])
                        } else {
                            format!("{}:{}", parts[0], parts[1])
                        };
                        seen_ga.insert(key);
                    }
                }
                combined_libs.push(lib.clone());
            }
        }
        if let Some(plibs) = parent.get("libraries").and_then(|l| l.as_array()) {
            for lib in plibs {
                let mut skip = false;
                if let Some(name) = lib.get("name").and_then(|n| n.as_str()) {
                    let parts: Vec<&str> = name.split(':').collect();
                    if parts.len() >= 2 {
                        let key = if parts.len() >= 4 {
                            format!("{}:{}:{}", parts[0], parts[1], parts[3])
                        } else {
                            format!("{}:{}", parts[0], parts[1])
                        };
                        if seen_ga.contains(&key) {
                            skip = true;
                        }
                    }
                }
                if !skip {
                    combined_libs.push(lib.clone());
                }
            }
        }
        obj.insert("libraries".to_string(), Value::Array(combined_libs));

        // Merge arguments (modern 1.13+)
        if child.get("arguments").is_some() || parent.get("arguments").is_some() {
            let mut jvm = parent
                .get("arguments")
                .and_then(|a| a.get("jvm"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if let Some(cjvm) = child
                .get("arguments")
                .and_then(|a| a.get("jvm"))
                .and_then(|v| v.as_array())
            {
                jvm.extend(cjvm.iter().cloned());
            }

            let mut game = parent
                .get("arguments")
                .and_then(|a| a.get("game"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if let Some(cgame) = child
                .get("arguments")
                .and_then(|a| a.get("game"))
                .and_then(|v| v.as_array())
            {
                game.extend(cgame.iter().cloned());
            }

            obj.insert("arguments".to_string(), json!({ "jvm": jvm, "game": game }));
        }

        // Legacy minecraftArguments override (e.g. 1.8.9 / 1.12.2 Forge / OptiFine)
        if let Some(legacy) = child.get("minecraftArguments") {
            obj.insert("minecraftArguments".to_string(), legacy.clone());
        }
    }

    // Decide which client JAR to put on classpath
    let child_jar = game_dir
        .join("versions")
        .join(version_id)
        .join(format!("{}.jar", version_id));
    let jar_id = if child_jar.exists() {
        version_id.to_string()
    } else {
        parent_id
    };

    Ok((merged, jar_id))
}

pub fn delete_version(game_dir: &Path, version_id: &str) -> Result<(), String> {
    let dir = game_dir.join("versions").join(version_id);
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|e| format!("Failed to delete version {}: {}", version_id, e))?;
    }
    Ok(())
}
