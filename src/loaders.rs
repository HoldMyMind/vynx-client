use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use zip::ZipArchive;

use crate::downloader::{install_version, resolve_libraries};
use crate::java_runtime::{download_file_verified, ensure_java_runtime};
use crate::models::{DownloadProgress, LoaderAvailability, ModLoader, OptiFineEntry, Settings};
use crate::versions::get_or_fetch_version_json;

const FABRIC_GAME_URL: &str = "https://meta.fabricmc.net/v2/versions/game";
const FORGE_PROMOS_URL: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const OPTIFINE_LIST_URL: &str = "https://bmclapi2.bangbang93.com/optifine/versionList";

#[derive(Deserialize)]
struct FabricGameEntry {
    version: String,
}

#[derive(Deserialize)]
struct FabricLoaderEntry {
    loader: FabricLoaderMeta,
}

#[derive(Deserialize)]
struct FabricLoaderMeta {
    version: String,
    stable: bool,
}

#[derive(Deserialize)]
struct ForgePromosResponse {
    promos: HashMap<String, String>,
}

#[derive(Deserialize)]
struct BmclOptiFineItem {
    mcversion: String,
    #[serde(rename = "type")]
    of_type: String,
    patch: String,
    filename: String,
}

/// Fetches live availability of Fabric, Forge, and OptiFine across all Minecraft versions.
pub async fn fetch_loader_availability(client: &Client) -> LoaderAvailability {
    let mut avail = LoaderAvailability::default();

    // 1. Fabric supported game versions
    if let Ok(resp) = client.get(FABRIC_GAME_URL).send().await {
        if let Ok(list) = resp.json::<Vec<FabricGameEntry>>().await {
            for item in list {
                avail.fabric_games.insert(item.version);
            }
        }
    }

    // 2. Forge promotions (prefer recommended, fallback to latest)
    if let Ok(resp) = client.get(FORGE_PROMOS_URL).send().await {
        if let Ok(promos) = resp.json::<ForgePromosResponse>().await {
            let mut latest_map: HashMap<String, String> = HashMap::new();
            let mut rec_map: HashMap<String, String> = HashMap::new();
            for (k, v) in promos.promos {
                if let Some(mc) = k.strip_suffix("-recommended") {
                    rec_map.insert(mc.to_string(), v);
                } else if let Some(mc) = k.strip_suffix("-latest") {
                    latest_map.insert(mc.to_string(), v);
                }
            }
            for (mc, fv) in latest_map {
                avail.forge_versions.insert(mc, fv);
            }
            for (mc, fv) in rec_map {
                avail.forge_versions.insert(mc, fv);
            }
        }
    }

    // 3. OptiFine builds from BMCLAPI
    if let Ok(resp) = client.get(OPTIFINE_LIST_URL).send().await {
        if let Ok(list) = resp.json::<Vec<BmclOptiFineItem>>().await {
            for item in list {
                // Keep latest entry per MC version (list is ordered oldest -> newest; non-pre preferred)
                let is_pre = item.patch.to_lowercase().contains("pre");
                let replace = match avail.optifine_versions.get(&item.mcversion) {
                    None => true,
                    Some(prev) => {
                        let prev_pre = prev.patch.to_lowercase().contains("pre");
                        !is_pre || prev_pre
                    }
                };
                if replace {
                    avail.optifine_versions.insert(
                        item.mcversion.clone(),
                        OptiFineEntry {
                            mc_version: item.mcversion,
                            of_type: item.of_type,
                            patch: item.patch,
                            filename: item.filename,
                        },
                    );
                }
            }
        }
    }

    avail.loaded = true;
    avail
}

fn maven_to_path(coord: &str) -> Option<String> {
    let (clean, ext) = if let Some((left, right)) = coord.split_once('@') {
        (left, right)
    } else {
        (coord, "jar")
    };
    let parts: Vec<&str> = clean.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group = parts[0].replace('.', "/");
    let artifact = parts[1];
    let version = parts[2];
    let suffix = if parts.len() >= 4 {
        format!("-{}", parts[3])
    } else {
        String::new()
    };
    Some(format!(
        "{}/{}/{}/{}-{}{}.{}",
        group, artifact, version, artifact, version, suffix, ext
    ))
}

/// Unified installation entry point for any ModLoader (Vanilla, Fabric, Forge, OptiFine, ForgeOptiFine).
/// Returns the resolved version ID inside `<gameDir>/versions/` ready for launching.
pub async fn install_with_loader<F>(
    client: &Client,
    base_game_dir: &Path,
    instance_game_dir: &Path,
    mc_version: &str,
    loader: ModLoader,
    avail: &LoaderAvailability,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<String, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    // Always ensure base Vanilla Minecraft + Java runtime are installed first
    install_version(
        client,
        base_game_dir,
        mc_version,
        settings,
        cancel.clone(),
        on_progress.clone(),
    )
    .await?;

    match loader {
        ModLoader::Vanilla => Ok(mc_version.to_string()),
        ModLoader::Fabric => {
            install_fabric(client, base_game_dir, mc_version, cancel, on_progress).await
        }
        ModLoader::Forge => {
            install_forge(client, base_game_dir, mc_version, avail, settings, cancel, on_progress)
                .await
        }
        ModLoader::OptiFine => {
            install_optifine_standalone(
                client,
                base_game_dir,
                mc_version,
                avail,
                settings,
                cancel,
                on_progress,
            )
            .await
        }
        ModLoader::ForgeOptiFine => {
            let forge_id = install_forge(
                client,
                base_game_dir,
                mc_version,
                avail,
                settings,
                cancel.clone(),
                on_progress.clone(),
            )
            .await?;
            install_optifine_as_forge_mod(
                client,
                instance_game_dir,
                mc_version,
                avail,
                cancel,
                on_progress,
            )
            .await?;
            Ok(forge_id)
        }
    }
}

async fn install_fabric<F>(
    client: &Client,
    game_dir: &Path,
    mc_version: &str,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<String, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    on_progress(DownloadProgress {
        version_id: mc_version.to_string(),
        phase: "loader".to_string(),
        message: format!("Fetching Fabric Loader for {}...", mc_version),
        percent: 0.90,
    });

    let loader_url = format!("https://meta.fabricmc.net/v2/versions/loader/{}", mc_version);
    let entries: Vec<FabricLoaderEntry> = client
        .get(&loader_url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Fabric Meta: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Fabric is not available for {}: {}", mc_version, e))?;

    let best = entries
        .iter()
        .find(|e| e.loader.stable)
        .or_else(|| entries.first())
        .ok_or_else(|| format!("No Fabric loader build available for Minecraft {}.", mc_version))?;

    let profile_url = format!(
        "https://meta.fabricmc.net/v2/versions/loader/{}/{}/profile/json",
        mc_version, best.loader.version
    );
    let profile_json: Value = client
        .get(&profile_url)
        .send()
        .await
        .map_err(|e| format!("Failed to download Fabric profile: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid Fabric profile JSON: {}", e))?;

    let version_id = profile_json
        .get("id")
        .and_then(|x| x.as_str())
        .ok_or("Fabric profile missing id")?
        .to_string();

    let ver_dir = game_dir.join("versions").join(&version_id);
    fs::create_dir_all(&ver_dir).map_err(|e| e.to_string())?;
    let json_path = ver_dir.join(format!("{}.json", version_id));
    fs::write(
        &json_path,
        serde_json::to_string_pretty(&profile_json).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;

    // Download Fabric libraries
    let resolved = resolve_libraries(&profile_json, game_dir);
    let total = resolved.downloads.len().max(1);
    for (i, (url, dest, sha1)) in resolved.downloads.iter().enumerate() {
        on_progress(DownloadProgress {
            version_id: version_id.clone(),
            phase: "loader".to_string(),
            message: format!("Downloading Fabric libraries ({}/{})", i + 1, total),
            percent: 0.90 + 0.09 * ((i + 1) as f32 / total as f32),
        });
        download_file_verified(client, url, dest, sha1.as_deref(), &cancel).await?;
    }

    on_progress(DownloadProgress {
        version_id: version_id.clone(),
        phase: "done".to_string(),
        message: format!("Fabric for {} is ready.", mc_version),
        percent: 1.0,
    });
    Ok(version_id)
}

async fn install_forge<F>(
    client: &Client,
    game_dir: &Path,
    mc_version: &str,
    avail: &LoaderAvailability,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<String, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let forge_ver = avail
        .forge_versions
        .get(mc_version)
        .ok_or_else(|| format!("Forge is not available for Minecraft {}.", mc_version))?
        .clone();

    let full_ver = format!("{}-{}", mc_version, forge_ver);
    let expected_id = format!("{}-forge-{}", mc_version, forge_ver);

    // Quick check if already installed
    let existing_json = game_dir
        .join("versions")
        .join(&expected_id)
        .join(format!("{}.json", expected_id));
    if existing_json.exists() {
        let _ = ensure_profile_libraries(client, game_dir, &existing_json, &cancel).await;
        return Ok(expected_id);
    }

    on_progress(DownloadProgress {
        version_id: expected_id.clone(),
        phase: "loader".to_string(),
        message: format!("Downloading Forge {} installer...", full_ver),
        percent: 0.88,
    });

    let cache_dir = game_dir.join("vynx-cache");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let installer_jar = cache_dir.join(format!("forge-{}-installer.jar", full_ver));

    // Try official Forge Maven first, then fallback to BMCLAPI mirror
    let primary_url = format!(
        "https://maven.minecraftforge.net/net/minecraftforge/forge/{}/forge-{}-installer.jar",
        full_ver, full_ver
    );
    let fallback_url = format!(
        "https://bmclapi2.bangbang93.com/forge/download?mcversion={}&version={}&category=installer&format=jar",
        mc_version, forge_ver
    );

    if download_file_verified(client, &primary_url, &installer_jar, None, &cancel)
        .await
        .is_err()
    {
        download_file_verified(client, &fallback_url, &installer_jar, None, &cancel).await?;
    }

    // Read install_profile.json & version.json from installer JAR
    let (install_profile, version_json_opt) = {
        let f = fs::File::open(&installer_jar).map_err(|e| format!("Open Forge installer: {}", e))?;
        let mut zip = ZipArchive::new(f).map_err(|e| format!("Invalid Forge installer jar: {}", e))?;

        let mut prof_str = String::new();
        zip.by_name("install_profile.json")
            .map_err(|_| "Forge installer missing install_profile.json".to_string())?
            .read_to_string(&mut prof_str)
            .map_err(|e| e.to_string())?;
        let prof: Value = serde_json::from_str(&prof_str).map_err(|e| e.to_string())?;

        let vj = match zip.by_name("version.json") {
            Ok(mut entry) => {
                let mut s = String::new();
                entry.read_to_string(&mut s).map_err(|e| e.to_string())?;
                Some(serde_json::from_str::<Value>(&s).map_err(|e| e.to_string())?)
            }
            Err(_) => None,
        };
        (prof, vj)
    };

    // CASE 1: Legacy Forge (1.7.10 – 1.12.2) has `versionInfo` + `install.filePath`
    if let Some(version_info) = install_profile.get("versionInfo") {
        let vid = version_info
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or(&expected_id)
            .to_string();

        // Extract universal jar embedded inside installer
        if let (Some(file_path), Some(maven_coord)) = (
            install_profile
                .get("install")
                .and_then(|i| i.get("filePath"))
                .and_then(|x| x.as_str()),
            install_profile
                .get("install")
                .and_then(|i| i.get("path"))
                .and_then(|x| x.as_str()),
        ) {
            if let Some(rel) = maven_to_path(maven_coord) {
                let dest = game_dir.join("libraries").join(rel);
                if let Some(p) = dest.parent() {
                    let _ = fs::create_dir_all(p);
                }
                let f = fs::File::open(&installer_jar).map_err(|e| e.to_string())?;
                let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
                if let Ok(mut entry) = zip.by_name(file_path) {
                    let mut buf = Vec::new();
                    let _ = entry.read_to_end(&mut buf);
                    let _ = fs::write(&dest, buf);
                };
            }
        }

        let ver_dir = game_dir.join("versions").join(&vid);
        fs::create_dir_all(&ver_dir).map_err(|e| e.to_string())?;
        let json_path = ver_dir.join(format!("{}.json", vid));
        fs::write(&json_path, serde_json::to_string_pretty(version_info).unwrap_or_default())
            .map_err(|e| e.to_string())?;

        ensure_profile_libraries(client, game_dir, &json_path, &cancel).await?;
        return Ok(vid);
    }

    // CASE 2: Modern Forge (1.13 – 1.21.x) — extract maven/* + run client processors natively!
    let version_json = version_json_opt.ok_or("Modern Forge installer missing version.json")?;
    let vid = version_json
        .get("id")
        .and_then(|x| x.as_str())
        .unwrap_or(&expected_id)
        .to_string();

    // Extract bundled maven/ files inside installer JAR to libraries/
    {
        let f = fs::File::open(&installer_jar).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            if let Ok(mut entry) = zip.by_index(i) {
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name().replace('\\', "/");
                if let Some(rel) = name.strip_prefix("maven/") {
                    let dest = game_dir.join("libraries").join(rel);
                    if let Some(p) = dest.parent() {
                        let _ = fs::create_dir_all(p);
                    }
                    let mut buf = Vec::new();
                    if entry.read_to_end(&mut buf).is_ok() {
                        let _ = fs::write(&dest, buf);
                    }
                }
            }
        }
    }

    // Download install_profile.json libraries (needed by Forge processors)
    on_progress(DownloadProgress {
        version_id: vid.clone(),
        phase: "loader".to_string(),
        message: "Downloading Forge processor libraries...".to_string(),
        percent: 0.91,
    });
    let prof_libs = resolve_libraries(&install_profile, game_dir);
    for (url, dest, sha1) in prof_libs.downloads {
        if !dest.exists() && !url.is_empty() {
            download_file_verified(client, &url, &dest, sha1.as_deref(), &cancel).await?;
        }
    }

    // Resolve Java executable to run Forge processors
    let vanilla_json = get_or_fetch_version_json(client, game_dir, mc_version).await?;
    let java_exe = resolve_java_for_tools(client, game_dir, mc_version, &vanilla_json, settings, cancel.clone(), on_progress.clone()).await?;

    // Prepare processor data map (client side)
    let libs_dir = game_dir.join("libraries");
    let mc_jar = game_dir
        .join("versions")
        .join(mc_version)
        .join(format!("{}.jar", mc_version));
    let mut data_map: HashMap<String, String> = HashMap::new();
    data_map.insert("SIDE".to_string(), "client".to_string());
    data_map.insert("MINECRAFT_JAR".to_string(), mc_jar.to_string_lossy().to_string());
    data_map.insert("ROOT".to_string(), game_dir.to_string_lossy().to_string());
    data_map.insert("LIBRARY_DIR".to_string(), libs_dir.to_string_lossy().to_string());
    data_map.insert("INSTALLER".to_string(), installer_jar.to_string_lossy().to_string());

    let extract_dir = cache_dir.join(format!("forge-data-{}", full_ver));
    fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;

    if let Some(data_obj) = install_profile.get("data").and_then(|d| d.as_object()) {
        let f = fs::File::open(&installer_jar).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;

        for (key, val) in data_obj {
            let Some(raw) = val.get("client").and_then(|c| c.as_str()) else {
                continue;
            };
            let resolved_val = if raw.starts_with('[') && raw.ends_with(']') {
                let coord = &raw[1..raw.len() - 1];
                if let Some(rel) = maven_to_path(coord) {
                    libs_dir.join(rel).to_string_lossy().to_string()
                } else {
                    raw.to_string()
                }
            } else if raw.starts_with('\'') && raw.ends_with('\'') {
                raw[1..raw.len() - 1].to_string()
            } else if let Some(inner_path) = raw.strip_prefix('/') {
                let out_file = extract_dir.join(inner_path);
                if let Some(p) = out_file.parent() {
                    let _ = fs::create_dir_all(p);
                }
                if let Ok(mut entry) = zip.by_name(inner_path) {
                    let mut buf = Vec::new();
                    let _ = entry.read_to_end(&mut buf);
                    let _ = fs::write(&out_file, buf);
                }
                out_file.to_string_lossy().to_string()
            } else {
                raw.to_string()
            };
            data_map.insert(key.clone(), resolved_val);
        }
    }

    // Run client-side Forge processors sequentially
    if let Some(processors) = install_profile.get("processors").and_then(|p| p.as_array()) {
        let client_procs: Vec<&Value> = processors
            .iter()
            .filter(|proc| match proc.get("sides").and_then(|s| s.as_array()) {
                None => true,
                Some(sides) => sides.iter().any(|s| s.as_str() == Some("client")),
            })
            .collect();

        let ptotal = client_procs.len().max(1);
        for (idx, proc) in client_procs.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled.".to_string());
            }
            on_progress(DownloadProgress {
                version_id: vid.clone(),
                phase: "loader".to_string(),
                message: format!("Running Forge patcher ({}/{})...", idx + 1, ptotal),
                percent: 0.93 + 0.05 * ((idx + 1) as f32 / ptotal as f32),
            });

            let Some(jar_coord) = proc.get("jar").and_then(|j| j.as_str()) else {
                continue;
            };
            let Some(jar_rel) = maven_to_path(jar_coord) else {
                continue;
            };
            let proc_jar = libs_dir.join(jar_rel);
            if !proc_jar.exists() {
                continue;
            }

            // Read Main-Class from processor JAR's META-INF/MANIFEST.MF
            let main_class = read_jar_main_class(&proc_jar)
                .ok_or_else(|| format!("Forge processor missing Main-Class: {}", proc_jar.display()))?;

            let mut cp_parts = vec![proc_jar.to_string_lossy().to_string()];
            if let Some(cp_arr) = proc.get("classpath").and_then(|c| c.as_array()) {
                for item in cp_arr {
                    if let Some(c) = item.as_str() {
                        if let Some(rel) = maven_to_path(c) {
                            cp_parts.push(libs_dir.join(rel).to_string_lossy().to_string());
                        }
                    }
                }
            }

            let mut proc_args = Vec::new();
            if let Some(args_arr) = proc.get("args").and_then(|a| a.as_array()) {
                for a in args_arr {
                    if let Some(raw_a) = a.as_str() {
                        let resolved = resolve_forge_token(raw_a, &data_map, &libs_dir);
                        proc_args.push(resolved);
                    }
                }
            }

            let mut cmd = Command::new(&java_exe);
            cmd.arg("-cp")
                .arg(cp_parts.join(";"))
                .arg(&main_class)
                .args(&proc_args)
                .current_dir(game_dir);

            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }

            let out = cmd
                .output()
                .map_err(|e| format!("Failed running Forge processor {}: {}", main_class, e))?;
            if !out.status.success() {
                let err_txt = String::from_utf8_lossy(&out.stderr);
                return Err(format!(
                    "Forge processor {} failed (code {:?}): {}",
                    main_class,
                    out.status.code(),
                    err_txt.chars().take(240).collect::<String>()
                ));
            }
        }
    }

    // Write version.json & download Forge runtime libraries
    let ver_dir = game_dir.join("versions").join(&vid);
    fs::create_dir_all(&ver_dir).map_err(|e| e.to_string())?;
    let json_path = ver_dir.join(format!("{}.json", vid));
    fs::write(
        &json_path,
        serde_json::to_string_pretty(&version_json).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;

    on_progress(DownloadProgress {
        version_id: vid.clone(),
        phase: "loader".to_string(),
        message: format!("Downloading Forge {} libraries...", forge_ver),
        percent: 0.98,
    });
    ensure_profile_libraries(client, game_dir, &json_path, &cancel).await?;

    on_progress(DownloadProgress {
        version_id: vid.clone(),
        phase: "done".to_string(),
        message: format!("Forge {} is ready.", full_ver),
        percent: 1.0,
    });
    Ok(vid)
}

async fn install_optifine_standalone<F>(
    client: &Client,
    game_dir: &Path,
    mc_version: &str,
    avail: &LoaderAvailability,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<String, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let entry = avail
        .optifine_versions
        .get(mc_version)
        .ok_or_else(|| format!("OptiFine is not available for Minecraft {}.", mc_version))?
        .clone();

    let of_ver_str = format!("{}_{}_{}", mc_version, entry.of_type, entry.patch);
    let version_id = format!("{}-OptiFine_{}_{}", mc_version, entry.of_type, entry.patch);
    let ver_json_path = game_dir
        .join("versions")
        .join(&version_id)
        .join(format!("{}.json", version_id));
    if ver_json_path.exists() {
        return Ok(version_id);
    }

    on_progress(DownloadProgress {
        version_id: version_id.clone(),
        phase: "loader".to_string(),
        message: format!("Downloading OptiFine {} {}...", entry.of_type, entry.patch),
        percent: 0.90,
    });

    let cache_dir = game_dir.join("vynx-cache");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let of_installer = cache_dir.join(&entry.filename);
    let dl_url = format!(
        "https://bmclapi2.bangbang93.com/optifine/{}/{}/{}",
        mc_version, entry.of_type, entry.patch
    );
    download_file_verified(client, &dl_url, &of_installer, None, &cancel).await?;

    // Extract bundled launchwrapper-of-*.jar if present inside OptiFine JAR
    let libs_dir = game_dir.join("libraries");
    let mut launchwrapper_coord = "net.minecraft:launchwrapper:1.12".to_string();
    let mut launchwrapper_url: Option<String> = Some("https://libraries.minecraft.net/".to_string());
    {
        let f = fs::File::open(&of_installer).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| format!("Invalid OptiFine jar: {}", e))?;
        for i in 0..zip.len() {
            if let Ok(mut ze) = zip.by_index(i) {
                let name = ze.name().to_string();
                if name.starts_with("launchwrapper-of-") && name.ends_with(".jar") {
                    let lw_ver = name
                        .trim_start_matches("launchwrapper-of-")
                        .trim_end_matches(".jar");
                    let rel = format!(
                        "optifine/launchwrapper-of/{}/launchwrapper-of-{}.jar",
                        lw_ver, lw_ver
                    );
                    let dest = libs_dir.join(&rel);
                    if let Some(p) = dest.parent() {
                        let _ = fs::create_dir_all(p);
                    }
                    let mut buf = Vec::new();
                    if ze.read_to_end(&mut buf).is_ok() {
                        let _ = fs::write(&dest, buf);
                    }
                    launchwrapper_coord = format!("optifine:launchwrapper-of:{}", lw_ver);
                    launchwrapper_url = None;
                    break;
                }
            }
        }
    }

    // Run optifine.Patcher headlessly to produce the patched OptiFine library JAR
    let vanilla_json = get_or_fetch_version_json(client, game_dir, mc_version).await?;
    let java_exe = resolve_java_for_tools(
        client,
        game_dir,
        mc_version,
        &vanilla_json,
        settings,
        cancel.clone(),
        on_progress.clone(),
    )
    .await?;

    let vanilla_jar = game_dir
        .join("versions")
        .join(mc_version)
        .join(format!("{}.jar", mc_version));
    let of_lib_rel = format!("optifine/OptiFine/{}/OptiFine-{}.jar", of_ver_str, of_ver_str);
    let of_lib_dest = libs_dir.join(&of_lib_rel);
    if let Some(p) = of_lib_dest.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }

    on_progress(DownloadProgress {
        version_id: version_id.clone(),
        phase: "loader".to_string(),
        message: "Patching OptiFine client library...".to_string(),
        percent: 0.95,
    });

    let mut cmd = Command::new(&java_exe);
    cmd.arg("-cp")
        .arg(&of_installer)
        .arg("optifine.Patcher")
        .arg(&vanilla_jar)
        .arg(&of_installer)
        .arg(&of_lib_dest);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let out = cmd.output().map_err(|e| format!("Failed running optifine.Patcher: {}", e))?;
    if !out.status.success() || !of_lib_dest.exists() {
        // Fallback: copy installer directly if older OptiFine doesn't need diff patching
        let _ = fs::copy(&of_installer, &of_lib_dest);
    }

    // Download launchwrapper 1.12 if needed (legacy MC <= 1.13)
    if let Some(ref base_url) = launchwrapper_url {
        if let Some(rel) = maven_to_path(&launchwrapper_coord) {
            let dest = libs_dir.join(&rel);
            let url = format!("{}{}", base_url, rel);
            download_file_verified(client, &url, &dest, None, &cancel).await?;
        }
    }

    // Build clean inheritsFrom profile JSON (handles both modern 1.13+ arguments and legacy minecraftArguments)
    let is_modern = vanilla_json.get("arguments").is_some();
    let profile_json = if is_modern {
        json!({
            "id": version_id,
            "inheritsFrom": mc_version,
            "type": "release",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "arguments": {
                "game": ["--tweakClass", "optifine.OptiFineTweaker"]
            },
            "libraries": [
                { "name": format!("optifine:OptiFine:{}", of_ver_str) },
                { "name": launchwrapper_coord }
            ]
        })
    } else {
        let base_args = vanilla_json
            .get("minecraftArguments")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        json!({
            "id": version_id,
            "inheritsFrom": mc_version,
            "type": "release",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "minecraftArguments": format!("{} --tweakClass optifine.OptiFineTweaker", base_args),
            "libraries": [
                { "name": format!("optifine:OptiFine:{}", of_ver_str) },
                { "name": launchwrapper_coord }
            ]
        })
    };

    if let Some(p) = ver_json_path.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    fs::write(
        &ver_json_path,
        serde_json::to_string_pretty(&profile_json).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;

    on_progress(DownloadProgress {
        version_id: version_id.clone(),
        phase: "done".to_string(),
        message: format!("OptiFine {} is ready.", of_ver_str),
        percent: 1.0,
    });
    Ok(version_id)
}

async fn install_optifine_as_forge_mod<F>(
    client: &Client,
    instance_game_dir: &Path,
    mc_version: &str,
    avail: &LoaderAvailability,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<(), String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let entry = avail
        .optifine_versions
        .get(mc_version)
        .ok_or_else(|| format!("OptiFine is not available for Minecraft {}.", mc_version))?;

    on_progress(DownloadProgress {
        version_id: mc_version.to_string(),
        phase: "loader".to_string(),
        message: format!("Installing OptiFine {} {} into Forge mods/...", entry.of_type, entry.patch),
        percent: 0.99,
    });

    let mods_dir = instance_game_dir.join("mods");
    fs::create_dir_all(&mods_dir).map_err(|e| e.to_string())?;
    let dest = mods_dir.join(&entry.filename);
    let url = format!(
        "https://bmclapi2.bangbang93.com/optifine/{}/{}/{}",
        mc_version, entry.of_type, entry.patch
    );
    download_file_verified(client, &url, &dest, None, &cancel).await?;
    Ok(())
}

async fn ensure_profile_libraries(
    client: &Client,
    game_dir: &Path,
    json_path: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let raw = fs::read_to_string(json_path).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let resolved = resolve_libraries(&v, game_dir);
    let mut seen = HashSet::new();
    for (url, dest, sha1) in resolved.downloads {
        if !seen.insert(dest.clone()) {
            continue;
        }
        if !dest.exists() && !url.is_empty() {
            // Try primary URL, fallback to Forge Maven if needed
            if download_file_verified(client, &url, &dest, sha1.as_deref(), cancel)
                .await
                .is_err()
            {
                if let Some(rel) = dest
                    .strip_prefix(game_dir.join("libraries"))
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                {
                    let alt = format!("https://maven.minecraftforge.net/{}", rel);
                    let _ = download_file_verified(client, &alt, &dest, sha1.as_deref(), cancel).await;
                }
            }
        }
    }
    Ok(())
}

async fn resolve_java_for_tools<F>(
    client: &Client,
    game_dir: &Path,
    mc_version: &str,
    vanilla_json: &Value,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<PathBuf, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    if settings.java_mode == "custom" && !settings.custom_java_path.trim().is_empty() {
        let p = PathBuf::from(settings.custom_java_path.trim());
        if p.exists() {
            return Ok(p);
        }
    }
    let comp = vanilla_json
        .get("javaVersion")
        .and_then(|j| j.get("component"))
        .and_then(|c| c.as_str())
        .unwrap_or("jre-legacy");
    ensure_java_runtime(client, game_dir, mc_version, comp, cancel, on_progress).await
}

fn read_jar_main_class(jar_path: &Path) -> Option<String> {
    let f = fs::File::open(jar_path).ok()?;
    let mut zip = ZipArchive::new(f).ok()?;
    let mut entry = zip.by_name("META-INF/MANIFEST.MF").ok()?;
    let mut manifest = String::new();
    entry.read_to_string(&mut manifest).ok()?;
    for line in manifest.lines() {
        if let Some(val) = line.strip_prefix("Main-Class:") {
            return Some(val.trim().to_string());
        }
    }
    None
}

fn resolve_forge_token(raw: &str, data_map: &HashMap<String, String>, libs_dir: &Path) -> String {
    if raw.starts_with('[') && raw.ends_with(']') {
        let coord = &raw[1..raw.len() - 1];
        if let Some(rel) = maven_to_path(coord) {
            return libs_dir.join(rel).to_string_lossy().to_string();
        }
    }
    let mut out = raw.to_string();
    for (k, v) in data_map {
        let tok = format!("{{{}}}", k);
        if out.contains(&tok) {
            out = out.replace(&tok, v);
        }
    }
    out
}
