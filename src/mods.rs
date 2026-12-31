use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::Utc;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Semaphore;
use zip::ZipArchive;

use crate::java_runtime::download_file_verified;
use crate::models::{
    ContentType, DownloadProgress, InstallationProfile, InstalledModItem, ModLoader,
    ModProjectDetail, ModSearchItem, ModSort, ModSource,
};

const MODRINTH_API: &str = "https://api.modrinth.com/v2";
const CURSEFORGE_API: &str = "https://api.curse.tools/v1/cf";

#[derive(Deserialize)]
struct SearchResponse {
    hits: Vec<SearchHit>,
}

#[derive(Deserialize)]
struct SearchHit {
    project_id: String,
    slug: String,
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    featured_gallery: Option<String>,
    #[serde(default)]
    gallery: Vec<String>,
}

#[derive(Deserialize)]
struct ModrinthVersion {
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    files: Vec<ModrinthFile>,
}

#[derive(Deserialize)]
struct ModrinthFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hashes: ModrinthHashes,
}

#[derive(Deserialize, Default)]
struct ModrinthHashes {
    sha1: Option<String>,
}

pub async fn search_content(
    client: &Client,
    query: &str,
    content_type: ContentType,
    source: ModSource,
    category: Option<&str>,
    sort: ModSort,
    mc_version: Option<&str>,
    loader: Option<ModLoader>,
) -> Result<Vec<ModSearchItem>, String> {
    match source {
        ModSource::Modrinth => {
            search_modrinth_ext(client, query, content_type, category, sort, mc_version, loader).await
        }
        ModSource::CurseForge => {
            search_curseforge(client, query, content_type, sort, mc_version, loader).await
        }
        ModSource::All => {
            let (mr_res, cf_res) = tokio::join!(
                search_modrinth_ext(client, query, content_type, category, sort, mc_version, loader),
                search_curseforge(client, query, content_type, sort, mc_version, loader),
            );
            let mut combined = Vec::new();
            let mr_items = mr_res.unwrap_or_default();
            let cf_items = cf_res.unwrap_or_default();
            if mr_items.is_empty() && cf_items.is_empty() {
                return Ok(combined);
            }
            // Interleave or sort combined results cleanly
            combined.extend(mr_items);
            combined.extend(cf_items);
            if sort == ModSort::Downloads {
                combined.sort_by(|a, b| b.downloads.cmp(&a.downloads));
            }
            Ok(combined)
        }
    }
}

async fn search_modrinth_ext(
    client: &Client,
    query: &str,
    content_type: ContentType,
    category: Option<&str>,
    sort: ModSort,
    mc_version: Option<&str>,
    loader: Option<ModLoader>,
) -> Result<Vec<ModSearchItem>, String> {
    let mut facets: Vec<Vec<String>> = vec![vec![format!("project_type:{}", content_type.modrinth_type())]];
    if let Some(v) = mc_version {
        if !v.trim().is_empty() {
            facets.push(vec![format!("versions:{}", v.trim())]);
        }
    }
    if content_type == ContentType::Mod {
        if let Some(l) = loader {
            if let Some(cat) = l.modrinth_category() {
                facets.push(vec![format!("categories:{}", cat)]);
            }
        }
    }
    if let Some(cat) = category {
        if !cat.trim().is_empty() {
            facets.push(vec![format!("categories:{}", cat.trim().to_lowercase())]);
        }
    }

    let index_str = match sort {
        ModSort::Relevance => "relevance",
        ModSort::Downloads => "downloads",
        ModSort::Updated => "updated",
        ModSort::Newest => "newest",
    };

    let facets_json = serde_json::to_string(&facets).unwrap_or_else(|_| "[]".to_string());
    let resp = client
        .get(format!("{}/search", MODRINTH_API))
        .query(&[
            ("query", query.trim()),
            ("limit", "24"),
            ("index", index_str),
            ("facets", facets_json.as_str()),
        ])
        .header("User-Agent", "VynxClient/1.3.0 (minecraft-launcher)")
        .send()
        .await
        .map_err(|e| format!("Modrinth request failed: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Modrinth search HTTP {}", resp.status()));
    }

    let parsed: SearchResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Modrinth search JSON: {}", e))?;

    let type_path = content_type.modrinth_type();
    Ok(parsed
        .hits
        .into_iter()
        .map(|h| {
            let cover = h
                .featured_gallery
                .filter(|u| !u.trim().is_empty())
                .or_else(|| h.gallery.first().cloned());
            let web_url = format!("https://modrinth.com/{}/{}", type_path, h.slug);
            ModSearchItem {
                project_id: h.project_id,
                slug: h.slug,
                title: h.title,
                author: h.author,
                description: h.description,
                downloads: h.downloads,
                project_type: h.project_type,
                content_type,
                source: ModSource::Modrinth,
                categories: h.categories,
                icon_url: h.icon_url.filter(|u| !u.trim().is_empty()),
                cover_url: cover,
                gallery_urls: h.gallery,
                web_url,
            }
        })
        .collect())
}

async fn search_curseforge(
    client: &Client,
    query: &str,
    content_type: ContentType,
    sort: ModSort,
    mc_version: Option<&str>,
    loader: Option<ModLoader>,
) -> Result<Vec<ModSearchItem>, String> {
    let sort_field = match sort {
        ModSort::Relevance => "1",
        ModSort::Downloads => "6",
        ModSort::Updated => "3",
        ModSort::Newest => "11",
    };
    let class_id = content_type.curseforge_class_id().to_string();
    let mut params: Vec<(&str, String)> = vec![
        ("gameId", "432".to_string()),
        ("classId", class_id),
        ("pageSize", "18".to_string()),
        ("sortField", sort_field.to_string()),
        ("sortOrder", "desc".to_string()),
    ];
    if !query.trim().is_empty() {
        params.push(("searchFilter", query.trim().to_string()));
    }
    if let Some(v) = mc_version {
        if !v.trim().is_empty() {
            params.push(("gameVersion", v.trim().to_string()));
        }
    }
    if content_type == ContentType::Mod {
        if let Some(l) = loader {
            let cf_loader = match l {
                ModLoader::Forge | ModLoader::ForgeOptiFine => Some("1"),
                ModLoader::Fabric => Some("4"),
                _ => None,
            };
            if let Some(cl) = cf_loader {
                params.push(("modLoaderType", cl.to_string()));
            }
        }
    }

    let resp = client
        .get(format!("{}/mods/search", CURSEFORGE_API))
        .query(&params)
        .header("User-Agent", "VynxClient/1.3.0 (minecraft-launcher)")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("CurseForge request failed: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("CurseForge HTTP {}", resp.status()));
    }

    let json: Value = resp.json().await.map_err(|e| e.to_string())?;
    let arr = json.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in arr {
        let id = item.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
        if id == 0 {
            continue;
        }
        let slug = item.get("slug").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let title = item.get("name").and_then(|x| x.as_str()).unwrap_or("Unknown").to_string();
        let author = item
            .get("authors")
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|x| x.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("CurseForge")
            .to_string();
        let description = item.get("summary").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let downloads = item.get("downloadCount").and_then(|x| x.as_u64()).unwrap_or(0);
        let icon_url = item
            .get("logo")
            .and_then(|l| l.get("thumbnailUrl").or_else(|| l.get("url")))
            .and_then(|u| u.as_str())
            .map(|s| s.to_string())
            .filter(|u| !u.trim().is_empty());
        let gallery_urls: Vec<String> = item
            .get("screenshots")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("url").or_else(|| x.get("thumbnailUrl")).and_then(|u| u.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let cover_url = gallery_urls.first().cloned();
        let categories: Vec<String> = item
            .get("categories")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                    .take(3)
                    .collect()
            })
            .unwrap_or_default();
        let web_url = item
            .get("links")
            .and_then(|l| l.get("websiteUrl"))
            .and_then(|u| u.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://www.curseforge.com/minecraft/mc-mods/{}", slug));

        out.push(ModSearchItem {
            project_id: format!("cf:{}", id),
            slug,
            title,
            author,
            description,
            downloads,
            project_type: content_type.modrinth_type().to_string(),
            content_type,
            source: ModSource::CurseForge,
            categories,
            icon_url,
            cover_url,
            gallery_urls,
            web_url,
        });
    }
    Ok(out)
}

pub async fn fetch_project_detail(
    client: &Client,
    item: &ModSearchItem,
) -> Result<ModProjectDetail, String> {
    if item.source == ModSource::CurseForge {
        let cf_id = item.project_id.strip_prefix("cf:").unwrap_or(&item.project_id);
        let resp = client
            .get(format!("{}/mods/{}", CURSEFORGE_API, cf_id))
            .header("User-Agent", "VynxClient/1.3.0")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let json: Value = resp.json().await.map_err(|e| e.to_string())?;
        let d = json.get("data").unwrap_or(&json);
        let gallery_urls: Vec<String> = d
            .get("screenshots")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("url").and_then(|u| u.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_else(|| item.gallery_urls.clone());
        let mut game_versions = Vec::new();
        if let Some(files) = d.get("latestFilesIndexes").and_then(|f| f.as_array()) {
            for f in files.iter().take(12) {
                if let Some(gv) = f.get("gameVersion").and_then(|x| x.as_str()) {
                    if !game_versions.contains(&gv.to_string()) {
                        game_versions.push(gv.to_string());
                    }
                }
            }
        }
        return Ok(ModProjectDetail {
            project_id: item.project_id.clone(),
            source: ModSource::CurseForge,
            content_type: item.content_type,
            title: item.title.clone(),
            author: item.author.clone(),
            description: item.description.clone(),
            body: item.description.clone(),
            downloads: item.downloads,
            followers: d.get("thumbsUpCount").and_then(|x| x.as_u64()).unwrap_or(0),
            categories: item.categories.clone(),
            game_versions,
            loaders: Vec::new(),
            icon_url: item.icon_url.clone(),
            gallery_urls,
            web_url: item.web_url.clone(),
        });
    }

    let resp = client
        .get(format!("{}/project/{}", MODRINTH_API, item.project_id))
        .header("User-Agent", "VynxClient/1.3.0")
        .send()
        .await
        .map_err(|e| format!("Failed loading project info: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Modrinth project HTTP {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let body = v
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or(&item.description)
        .to_string();
    let followers = v.get("followers").and_then(|x| x.as_u64()).unwrap_or(0);
    let game_versions: Vec<String> = v
        .get("game_versions")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().rev().filter_map(|x| x.as_str().map(|s| s.to_string())).take(12).collect())
        .unwrap_or_default();
    let loaders: Vec<String> = v
        .get("loaders")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let gallery_urls: Vec<String> = v
        .get("gallery")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|g| g.get("url").and_then(|u| u.as_str()).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_else(|| item.gallery_urls.clone());

    Ok(ModProjectDetail {
        project_id: item.project_id.clone(),
        source: ModSource::Modrinth,
        content_type: item.content_type,
        title: item.title.clone(),
        author: item.author.clone(),
        description: item.description.clone(),
        body,
        downloads: item.downloads,
        followers,
        categories: item.categories.clone(),
        game_versions,
        loaders,
        icon_url: item.icon_url.clone(),
        gallery_urls,
        web_url: item.web_url.clone(),
    })
}

pub async fn install_content_item(
    client: &Client,
    item: &ModSearchItem,
    mc_version: Option<&str>,
    loader: Option<ModLoader>,
    instance_dir: &Path,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let target_dir = instance_dir.join(item.content_type.folder_name());
    fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;

    if item.source == ModSource::CurseForge {
        let cf_id = item.project_id.strip_prefix("cf:").unwrap_or(&item.project_id);
        let mut params: Vec<(&str, String)> = vec![("pageSize", "20".to_string())];
        if let Some(v) = mc_version {
            if !v.trim().is_empty() {
                params.push(("gameVersion", v.trim().to_string()));
            }
        }
        if item.content_type == ContentType::Mod {
            if let Some(l) = loader {
                let cl = match l {
                    ModLoader::Forge | ModLoader::ForgeOptiFine => Some("1"),
                    ModLoader::Fabric => Some("4"),
                    _ => None,
                };
                if let Some(c) = cl {
                    params.push(("modLoaderType", c.to_string()));
                }
            }
        }
        let resp = client
            .get(format!("{}/mods/{}/files", CURSEFORGE_API, cf_id))
            .query(&params)
            .header("User-Agent", "VynxClient/1.3.0")
            .send()
            .await
            .map_err(|e| format!("CurseForge files request failed: {}", e))?;
        let json: Value = resp.json().await.map_err(|e| e.to_string())?;
        let mut files = json.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
        if files.is_empty() {
            // Fallback without version filter
            let resp2 = client
                .get(format!("{}/mods/{}/files", CURSEFORGE_API, cf_id))
                .query(&[("pageSize", "10")])
                .header("User-Agent", "VynxClient/1.3.0")
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let j2: Value = resp2.json().await.map_err(|e| e.to_string())?;
            files = j2.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
        }
        let file_obj = files
            .into_iter()
            .find(|f| f.get("downloadUrl").and_then(|u| u.as_str()).map(|s| !s.is_empty()).unwrap_or(false))
            .ok_or_else(|| format!("CurseForge author disabled direct download for '{}'. Open its page to download manually.", item.title))?;
        let url = file_obj.get("downloadUrl").and_then(|u| u.as_str()).ok_or("Missing downloadUrl")?;
        let fname = file_obj.get("fileName").and_then(|n| n.as_str()).unwrap_or("content.jar");
        let dest = target_dir.join(fname);
        download_file_verified(client, url, &dest, None, cancel).await?;
        return Ok(fname.to_string());
    }

    // Modrinth install (Mod, ResourcePack, Shader, DataPack)
    let eff_loader = if item.content_type == ContentType::Mod { loader } else { None };
    install_modrinth_mod(client, &item.project_id, &item.title, mc_version, eff_loader, &target_dir, cancel).await
}

pub async fn fetch_image_resized(
    client: &Client,
    url: &str,
    max_w: u32,
    max_h: u32,
) -> Option<image::RgbaImage> {
    let resp = client
        .get(url)
        .header("User-Agent", "VynxClient/1.3.0 (minecraft-launcher)")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let rgba = img.to_rgba8();
    if rgba.width() > max_w || rgba.height() > max_h {
        let resized = img.thumbnail(max_w, max_h).to_rgba8();
        Some(resized)
    } else {
        Some(rgba)
    }
}

pub async fn fetch_mod_icon(client: &Client, url: &str) -> Option<image::RgbaImage> {
    fetch_image_resized(client, url, 72, 72).await
}

pub async fn install_modrinth_mod(
    client: &Client,
    project_id: &str,
    title: &str,
    mc_version: Option<&str>,
    loader: Option<ModLoader>,
    mods_dir: &Path,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let mut req = client
        .get(format!("{}/project/{}/version", MODRINTH_API, project_id))
        .header("User-Agent", "VynxClient/1.0.0 (minecraft-launcher)");

    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(v) = mc_version {
        if !v.trim().is_empty() {
            params.push(("game_versions", format!("[\"{}\"]", v.trim())));
        }
    }
    if let Some(l) = loader {
        if let Some(cat) = l.modrinth_category() {
            params.push(("loaders", format!("[\"{}\"]", cat)));
        }
    }
    if !params.is_empty() {
        req = req.query(&params);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Failed fetching versions for {}: {}", title, e))?;
    if !resp.status().is_success() {
        return Err(format!("Modrinth version HTTP {}", resp.status()));
    }

    let mut versions: Vec<ModrinthVersion> = resp
        .json()
        .await
        .map_err(|e| format!("Invalid version JSON: {}", e))?;

    // If strict filter returned empty, retry without loader/version filter and pick best match
    if versions.is_empty() && !params.is_empty() {
        let fallback = client
            .get(format!("{}/project/{}/version", MODRINTH_API, project_id))
            .header("User-Agent", "VynxClient/1.0.0 (minecraft-launcher)")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if fallback.status().is_success() {
            versions = fallback.json().await.unwrap_or_default();
        }
    }

    let picked = versions
        .into_iter()
        .find(|v| !v.files.is_empty())
        .ok_or_else(|| format!("No downloadable file found for '{}'.", title))?;

    let file = picked
        .files
        .iter()
        .find(|f| f.primary)
        .or_else(|| picked.files.first())
        .ok_or("Missing file entry")?;

    fs::create_dir_all(mods_dir).map_err(|e| e.to_string())?;
    let dest = mods_dir.join(&file.filename);
    download_file_verified(client, &file.url, &dest, file.hashes.sha1.as_deref(), cancel).await?;
    Ok(file.filename.clone())
}

/// Downloads and unpacks a Modrinth `.mrpack` modpack into its own isolated instance directory
/// and returns a ready-to-use `InstallationProfile`.
pub async fn install_modrinth_modpack<F>(
    client: &Client,
    project_id: &str,
    slug: &str,
    title: &str,
    mc_version_hint: Option<&str>,
    base_game_dir: &Path,
    cancel: Arc<AtomicBool>,
    on_progress: Arc<F>,
) -> Result<InstallationProfile, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    on_progress(DownloadProgress {
        version_id: title.to_string(),
        phase: "modpack".to_string(),
        message: format!("Fetching modpack metadata for {}...", title),
        percent: 0.05,
    });

    let mut req = client
        .get(format!("{}/project/{}/version", MODRINTH_API, project_id))
        .header("User-Agent", "VynxClient/1.0.0 (minecraft-launcher)");
    if let Some(v) = mc_version_hint {
        if !v.trim().is_empty() {
            req = req.query(&[("game_versions", format!("[\"{}\"]", v.trim()))]);
        }
    }

    let mut versions: Vec<ModrinthVersion> = req
        .send()
        .await
        .map_err(|e| format!("Modrinth error: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid modpack JSON: {}", e))?;

    if versions.is_empty() {
        let fallback = client
            .get(format!("{}/project/{}/version", MODRINTH_API, project_id))
            .header("User-Agent", "VynxClient/1.0.0 (minecraft-launcher)")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        versions = fallback.json().await.unwrap_or_default();
    }

    let ver = versions
        .into_iter()
        .find(|v| v.files.iter().any(|f| f.filename.ends_with(".mrpack")))
        .ok_or_else(|| format!("No .mrpack file found for '{}'.", title))?;

    let mrpack_file = ver
        .files
        .iter()
        .find(|f| f.filename.ends_with(".mrpack"))
        .ok_or("Missing .mrpack entry")?;

    let cache_dir = base_game_dir.join("vynx-cache");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let mrpack_path = cache_dir.join(&mrpack_file.filename);

    on_progress(DownloadProgress {
        version_id: title.to_string(),
        phase: "modpack".to_string(),
        message: format!("Downloading {}...", mrpack_file.filename),
        percent: 0.12,
    });
    download_file_verified(
        client,
        &mrpack_file.url,
        &mrpack_path,
        mrpack_file.hashes.sha1.as_deref(),
        &cancel,
    )
    .await?;

    // Parse modrinth.index.json from .mrpack
    let index_json: Value = {
        let f = fs::File::open(&mrpack_path).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| format!("Invalid .mrpack zip: {}", e))?;
        let mut s = String::new();
        zip.by_name("modrinth.index.json")
            .map_err(|_| "Modpack missing modrinth.index.json".to_string())?
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        serde_json::from_str(&s).map_err(|e| e.to_string())?
    };

    let deps = index_json.get("dependencies").and_then(|d| d.as_object());
    let mc_version = deps
        .and_then(|d| d.get("minecraft"))
        .and_then(|x| x.as_str())
        .or_else(|| ver.game_versions.first().map(|s| s.as_str()))
        .ok_or("Modpack missing Minecraft version dependency")?
        .to_string();

    let loader = if deps.and_then(|d| d.get("fabric-loader")).is_some()
        || ver.loaders.iter().any(|l| l == "fabric")
    {
        ModLoader::Fabric
    } else if deps.and_then(|d| d.get("forge")).is_some()
        || ver.loaders.iter().any(|l| l == "forge")
    {
        ModLoader::Forge
    } else {
        ModLoader::Vanilla
    };

    let safe_slug: String = slug
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let instance_dir = base_game_dir.join("instances").join(&safe_slug);
    fs::create_dir_all(&instance_dir).map_err(|e| e.to_string())?;

    // Download all client files declared in modrinth.index.json
    let mut dl_tasks: Vec<(String, PathBuf, Option<String>)> = Vec::new();
    if let Some(files) = index_json.get("files").and_then(|f| f.as_array()) {
        for item in files {
            // Skip server-only mods
            if let Some(client_env) = item
                .get("env")
                .and_then(|e| e.get("client"))
                .and_then(|c| c.as_str())
            {
                if client_env == "unsupported" {
                    continue;
                }
            }
            let Some(rel_path) = item.get("path").and_then(|p| p.as_str()) else {
                continue;
            };
            let Some(url) = item
                .get("downloads")
                .and_then(|d| d.as_array())
                .and_then(|a| a.first())
                .and_then(|u| u.as_str())
            else {
                continue;
            };
            let sha1 = item
                .get("hashes")
                .and_then(|h| h.get("sha1"))
                .and_then(|s| s.as_str())
                .map(|s| s.to_string());

            // Prevent path traversal
            if rel_path.contains("..") || rel_path.starts_with('/') || rel_path.starts_with('\\') {
                continue;
            }
            dl_tasks.push((url.to_string(), instance_dir.join(rel_path), sha1));
        }
    }

    let total = dl_tasks.len().max(1);
    let done = Arc::new(AtomicUsize::new(0));
    let sem = Arc::new(Semaphore::new(10));
    let mut handles = Vec::with_capacity(dl_tasks.len());

    for (url, dest, sha1) in dl_tasks {
        let client = client.clone();
        let cancel = cancel.clone();
        let done = done.clone();
        let sem = sem.clone();
        let on_progress = on_progress.clone();
        let tname = title.to_string();

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.map_err(|_| "Semaphore closed".to_string())?;
            download_file_verified(&client, &url, &dest, sha1.as_deref(), &cancel).await?;
            let cur = done.fetch_add(1, Ordering::Relaxed) + 1;
            on_progress(DownloadProgress {
                version_id: tname,
                phase: "modpack".to_string(),
                message: format!("Downloading modpack files ({}/{})", cur, total),
                percent: 0.15 + 0.72 * (cur as f32 / total as f32),
            });
            Ok::<(), String>(())
        }));
    }

    for h in handles {
        h.await.map_err(|e| e.to_string())??;
    }

    // Extract overrides/ and client-overrides/
    on_progress(DownloadProgress {
        version_id: title.to_string(),
        phase: "modpack".to_string(),
        message: "Extracting modpack configs & overrides...".to_string(),
        percent: 0.92,
    });
    {
        let f = fs::File::open(&mrpack_path).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            if let Ok(mut entry) = zip.by_index(i) {
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name().replace('\\', "/");
                let rel_opt = name
                    .strip_prefix("overrides/")
                    .or_else(|| name.strip_prefix("client-overrides/"));
                if let Some(rel) = rel_opt {
                    if rel.contains("..") || rel.is_empty() {
                        continue;
                    }
                    let dest = instance_dir.join(rel);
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

    on_progress(DownloadProgress {
        version_id: title.to_string(),
        phase: "done".to_string(),
        message: format!("Modpack '{}' installed!", title),
        percent: 1.0,
    });

    Ok(InstallationProfile {
        id: format!("pack-{}-{}", safe_slug, Utc::now().timestamp_millis()),
        name: title.to_string(),
        mc_version,
        loader,
        resolved_version_id: None,
        custom_game_dir: Some(instance_dir.to_string_lossy().to_string()),
        created_at: Utc::now().to_rfc3339(),
    })
}

pub fn list_installed_mods(mods_dir: &Path) -> Vec<InstalledModItem> {
    let mut items = Vec::new();
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return items;
    };
    for e in entries.flatten() {
        let path = e.path();
        if !path.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let enabled = name.ends_with(".jar") || name.ends_with(".zip");
        let disabled = name.ends_with(".jar.disabled") || name.ends_with(".zip.disabled");
        if !enabled && !disabled {
            continue;
        }
        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
        items.push(InstalledModItem {
            file_name: name,
            full_path: path.to_string_lossy().to_string(),
            enabled,
            size_bytes: size,
        });
    }
    items.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
    items
}

pub fn toggle_mod(full_path: &str) -> Result<(), String> {
    let p = PathBuf::from(full_path);
    if !p.exists() {
        return Err("Mod file not found.".to_string());
    }
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid filename")?;
    let new_name = if let Some(stripped) = name.strip_suffix(".disabled") {
        stripped.to_string()
    } else {
        format!("{}.disabled", name)
    };
    let dest = p.with_file_name(new_name);
    fs::rename(&p, &dest).map_err(|e| format!("Failed toggling mod: {}", e))
}

pub fn delete_mod(full_path: &str) -> Result<(), String> {
    let p = PathBuf::from(full_path);
    if p.exists() {
        fs::remove_file(&p).map_err(|e| format!("Failed deleting mod: {}", e))?;
    }
    Ok(())
}

pub fn import_local_mod(src: &Path, mods_dir: &Path) -> Result<String, String> {
    fs::create_dir_all(mods_dir).map_err(|e| e.to_string())?;
    let fname = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid mod file name")?
        .to_string();
    let dest = mods_dir.join(&fname);
    fs::copy(src, &dest).map_err(|e| format!("Failed copying mod: {}", e))?;
    Ok(fname)
}
