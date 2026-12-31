use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use image::{ImageBuffer, Rgba, RgbaImage};
use reqwest::Client;
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::store::app_data_dir;

pub const SKIN_PACK_NAME: &str = "VynxLocalSkin.zip";
pub const THEME_PACK_NAME: &str = "VynxClientTheme.zip";

/// Auto-detects the exact resource pack_format for any Minecraft version by reading `version.json`
/// directly from the client JAR (zero incompatible resource pack warnings on 1.16.5 -> 1.21.11!).
pub fn detect_pack_format(client_jar: &Path, version_id: &str) -> u32 {
    if let Ok(file) = fs::File::open(client_jar) {
        if let Ok(mut archive) = ZipArchive::new(file) {
            if let Ok(mut entry) = archive.by_name("version.json") {
                let mut raw = String::new();
                if entry.read_to_string(&mut raw).is_ok() {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        if let Some(pv) = v.get("pack_version") {
                            if let Some(n) = pv.as_u64() {
                                return n as u32;
                            }
                            if let Some(n) = pv.get("resource_major").and_then(|x| x.as_u64()) {
                                return n as u32;
                            }
                            if let Some(n) = pv.get("resource").and_then(|x| x.as_u64()) {
                                return n as u32;
                            }
                        }
                    }
                }
            }
        }
    }
    // Fallback heuristic if version.json is missing (e.g. pre-1.14)
    if version_id.starts_with("1.8") {
        1
    } else if version_id.starts_with("1.12") {
        3
    } else if version_id.starts_with("1.16") {
        6
    } else if version_id.starts_with("1.17") {
        7
    } else if version_id.starts_with("1.18") {
        8
    } else if version_id.starts_with("1.19") {
        9
    } else if version_id.starts_with("1.20.1") || version_id.starts_with("1.20") {
        15
    } else {
        34
    }
}

fn build_pack_mcmeta(pack_format: u32, description: &str) -> String {
    if pack_format >= 18 {
        format!(
            "{{\n  \"pack\": {{\n    \"pack_format\": {},\n    \"min_format\": 1,\n    \"max_format\": 999,\n    \"supported_formats\": {{\"min_inclusive\": 1, \"max_inclusive\": 999}},\n    \"description\": \"{}\"\n  }}\n}}",
            pack_format, description
        )
    } else {
        format!(
            "{{\n  \"pack\": {{\n    \"pack_format\": {},\n    \"description\": \"{}\"\n  }}\n}}",
            pack_format, description
        )
    }
}

pub fn skins_dir() -> PathBuf {
    let d = app_data_dir().join("skins");
    let _ = fs::create_dir_all(&d);
    d
}

fn safe_skin_filename(account_id: &str) -> String {
    let clean: String = account_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{}.png", clean)
}

/// Normalizes any uploaded/downloaded Minecraft skin (64x64 or legacy 64x32) into a 64x64 RGBA PNG.
fn normalize_skin_image(bytes: &[u8]) -> Result<RgbaImage, String> {
    let dyn_img = image::load_from_memory(bytes)
        .map_err(|e| format!("Invalid image file (PNG/JPG expected): {}", e))?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();

    if w == 64 && h == 64 {
        return Ok(rgba);
    }
    if w == 64 && h == 32 {
        // Upgrade legacy 64x32 skin into 64x64 (duplicate arm & leg)
        let mut out: RgbaImage = ImageBuffer::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 0..32 {
            for x in 0..64 {
                out.put_pixel(x, y, *rgba.get_pixel(x, y));
            }
        }
        // Copy right leg (0..16, 16..32) -> left leg (16..32, 48..64)
        for y in 0..16 {
            for x in 0..16 {
                out.put_pixel(16 + x, 48 + y, *rgba.get_pixel(x, 16 + y));
            }
        }
        // Copy right arm (40..56, 16..32) -> left arm (32..48, 48..64)
        for y in 0..16 {
            for x in 0..16 {
                out.put_pixel(32 + x, 48 + y, *rgba.get_pixel(40 + x, 16 + y));
            }
        }
        return Ok(out);
    }
    if w == h && w > 64 {
        let resized = image::imageops::resize(&rgba, 64, 64, image::imageops::FilterType::Nearest);
        return Ok(resized);
    }
    Err(format!(
        "Skin must be 64x64 or 64x32 pixels (got {}x{}).",
        w, h
    ))
}

pub fn save_skin_rgba(account_id: &str, img: &RgbaImage) -> Result<String, String> {
    let dest = skins_dir().join(safe_skin_filename(account_id));
    img.save(&dest)
        .map_err(|e| format!("Failed saving skin PNG: {}", e))?;
    Ok(dest.to_string_lossy().to_string())
}

pub fn save_skin_from_file(account_id: &str, src: &Path) -> Result<(String, RgbaImage), String> {
    let bytes = fs::read(src).map_err(|e| format!("Failed reading skin file: {}", e))?;
    let img = normalize_skin_image(&bytes)?;
    let path = save_skin_rgba(account_id, &img)?;
    Ok((path, img))
}

/// Downloads a skin from a direct HTTP(S) URL OR from a Minecraft username via mc-heads.net.
pub async fn download_skin_from_url_or_name(
    client: &Client,
    account_id: &str,
    input: &str,
) -> Result<(String, RgbaImage), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter a skin PNG URL or a Minecraft username.".to_string());
    }
    let url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://mc-heads.net/skin/{}", trimmed)
    };

    let resp = client
        .get(&url)
        .header("User-Agent", "VynxClient/1.0.0")
        .send()
        .await
        .map_err(|e| format!("Failed downloading skin: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Skin download returned HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let img = normalize_skin_image(&bytes)?;
    let path = save_skin_rgba(account_id, &img)?;
    Ok((path, img))
}

/// Generates a clean editable default 64x64 Minecraft character skin in Vynx green hoodie style.
pub fn generate_default_skin(username: &str) -> RgbaImage {
    let mut img: RgbaImage = ImageBuffer::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
    let seed: usize = username
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));

    let skin_tones = [
        Rgba([214, 171, 130, 255]),
        Rgba([230, 192, 155, 255]),
        Rgba([168, 120, 82, 255]),
    ];
    let hair_tones = [
        Rgba([46, 32, 22, 255]),
        Rgba([28, 24, 22, 255]),
        Rgba([88, 52, 28, 255]),
    ];

    let skin = skin_tones[seed % skin_tones.len()];
    let hair = hair_tones[(seed / 3) % hair_tones.len()];
    let shirt = Rgba([82, 165, 53, 255]);
    let shirt_dark = Rgba([44, 102, 26, 255]);
    let pants = Rgba([26, 40, 22, 255]);
    let shoes = Rgba([16, 24, 14, 255]);

    let mut fill = |x0: u32, y0: u32, w: u32, h: u32, c: Rgba<u8>| {
        for y in y0..(y0 + h) {
            for x in x0..(x0 + w) {
                if x < 64 && y < 64 {
                    img.put_pixel(x, y, c);
                }
            }
        }
    };

    // Head base (0..32, 0..16)
    fill(0, 8, 32, 8, skin);
    fill(8, 0, 16, 8, hair);
    // Hair top & sides
    fill(0, 8, 32, 2, hair);
    fill(24, 8, 8, 6, hair); // back of head
    // Face at (8..16, 8..16)
    fill(9, 12, 1, 1, Rgba([255, 255, 255, 255]));
    fill(10, 12, 1, 1, shirt);
    fill(13, 12, 1, 1, shirt);
    fill(14, 12, 1, 1, Rgba([255, 255, 255, 255]));
    fill(11, 13, 2, 1, Rgba([166, 120, 86, 255]));
    fill(10, 14, 4, 1, Rgba([130, 86, 58, 255]));

    // Torso (16..40, 16..32) — Vynx green jacket
    fill(16, 16, 24, 16, shirt);
    fill(20, 20, 8, 12, shirt);
    fill(22, 20, 4, 12, shirt_dark); // zipper / inner tee

    // Right Arm (40..56, 16..32) & Left Arm (32..48, 48..64)
    fill(40, 16, 16, 12, shirt);
    fill(40, 28, 16, 4, skin);
    fill(32, 48, 16, 12, shirt);
    fill(32, 60, 16, 4, skin);

    // Right Leg (0..16, 16..32) & Left Leg (16..32, 48..64)
    fill(0, 16, 16, 13, pants);
    fill(0, 29, 16, 3, shoes);
    fill(16, 48, 16, 13, pants);
    fill(16, 61, 16, 3, shoes);

    img
}

pub fn load_skin_rgba(path: &str) -> Option<RgbaImage> {
    let bytes = fs::read(path).ok()?;
    normalize_skin_image(&bytes).ok()
}

/// Builds/updates `<instanceDir>/resourcepacks/VynxLocalSkin.zip` so offline accounts display
/// their custom local skin across ALL Minecraft versions (1.8.9 through 1.21.x, Vanilla & modded!).
pub fn sync_offline_skin_pack(
    instance_dir: &Path,
    skin_path_opt: Option<&str>,
    pack_format: u32,
) -> Result<(), String> {
    let rp_dir = instance_dir.join("resourcepacks");
    let zip_path = rp_dir.join(SKIN_PACK_NAME);

    let Some(skin_path) = skin_path_opt else {
        let _ = set_resource_pack_enabled(instance_dir, SKIN_PACK_NAME, false);
        return Ok(());
    };

    let p = Path::new(skin_path);
    if !p.exists() {
        let _ = set_resource_pack_enabled(instance_dir, SKIN_PACK_NAME, false);
        return Ok(());
    }

    let skin_bytes = fs::read(p).map_err(|e| format!("Failed reading skin: {}", e))?;
    fs::create_dir_all(&rp_dir).map_err(|e| e.to_string())?;

    let file = fs::File::create(&zip_path).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let mcmeta = build_pack_mcmeta(pack_format, "Vynx Client Local Offline Skin");
    zip.start_file("pack.mcmeta", opts).map_err(|e| e.to_string())?;
    zip.write_all(mcmeta.as_bytes()).map_err(|e| e.to_string())?;

    // Cover every default offline player skin path from 1.8.9 -> 1.21.x!
    let targets = [
        "assets/minecraft/textures/entity/steve.png",
        "assets/minecraft/textures/entity/alex.png",
        "assets/minecraft/textures/entity/player/wide/steve.png",
        "assets/minecraft/textures/entity/player/wide/alex.png",
        "assets/minecraft/textures/entity/player/wide/ari.png",
        "assets/minecraft/textures/entity/player/wide/efe.png",
        "assets/minecraft/textures/entity/player/wide/kai.png",
        "assets/minecraft/textures/entity/player/wide/makena.png",
        "assets/minecraft/textures/entity/player/wide/noor.png",
        "assets/minecraft/textures/entity/player/wide/sunny.png",
        "assets/minecraft/textures/entity/player/wide/zuri.png",
        "assets/minecraft/textures/entity/player/slim/steve.png",
        "assets/minecraft/textures/entity/player/slim/alex.png",
        "assets/minecraft/textures/entity/player/slim/ari.png",
        "assets/minecraft/textures/entity/player/slim/efe.png",
        "assets/minecraft/textures/entity/player/slim/kai.png",
        "assets/minecraft/textures/entity/player/slim/makena.png",
        "assets/minecraft/textures/entity/player/slim/noor.png",
        "assets/minecraft/textures/entity/player/slim/sunny.png",
        "assets/minecraft/textures/entity/player/slim/zuri.png",
    ];

    for t in targets {
        zip.start_file(t, opts).map_err(|e| e.to_string())?;
        zip.write_all(&skin_bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;

    set_resource_pack_enabled(instance_dir, SKIN_PACK_NAME, true)?;
    Ok(())
}

/// Builds/enables `<instanceDir>/resourcepacks/VynxClientTheme.zip` giving Minecraft Vynx Client's
/// signature dark-emerald fill + bright `rgb(82, 165, 53)` sharp-bordered UI buttons & hotbar,
/// while preserving vanilla icon sprites (like the Language globe!) in `widgets.png`.
pub fn sync_vynx_theme_pack(
    instance_dir: &Path,
    client_jar: &Path,
    enable_vynx_ui: bool,
    pack_format: u32,
) -> Result<(), String> {
    if !enable_vynx_ui {
        let _ = set_resource_pack_enabled(instance_dir, THEME_PACK_NAME, false);
        return Ok(());
    }

    let rp_dir = instance_dir.join("resourcepacks");
    fs::create_dir_all(&rp_dir).map_err(|e| e.to_string())?;
    let zip_path = rp_dir.join(THEME_PACK_NAME);

    let file = fs::File::create(&zip_path).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let mcmeta = build_pack_mcmeta(pack_format, "Vynx Client Emerald UI Theme");
    zip.start_file("pack.mcmeta", opts).map_err(|e| e.to_string())?;
    zip.write_all(mcmeta.as_bytes()).map_err(|e| e.to_string())?;

    // Helper to draw a Vynx sharp-bordered button (dark emerald fill + rgb(82,165,53) border!)
    let draw_vynx_btn = |w: u32, h: u32, fill: Rgba<u8>, border: Rgba<u8>, top_hl: Rgba<u8>| -> Vec<u8> {
        let mut img: RgbaImage = ImageBuffer::from_pixel(w, h, fill);
        for x in 0..w {
            img.put_pixel(x, 0, border);
            img.put_pixel(x, h - 1, border);
            if h > 3 {
                img.put_pixel(x, 1, top_hl);
            }
        }
        for y in 0..h {
            img.put_pixel(0, y, border);
            img.put_pixel(w - 1, y, border);
        }
        encode_png(&img)
    };

    let btn_normal = draw_vynx_btn(
        200,
        20,
        Rgba([11, 24, 10, 238]),
        Rgba([82, 165, 53, 255]),
        Rgba([22, 46, 17, 255]),
    );
    let btn_hover = draw_vynx_btn(
        200,
        20,
        Rgba([20, 44, 16, 248]),
        Rgba([122, 206, 91, 255]),
        Rgba([82, 165, 53, 255]),
    );
    let btn_disabled = draw_vynx_btn(
        200,
        20,
        Rgba([8, 14, 7, 210]),
        Rgba([30, 54, 24, 255]),
        Rgba([14, 24, 12, 255]),
    );

    let nine_slice_meta = r#"{
  "gui": {
    "scaling": {
      "type": "nine_slice",
      "width": 200,
      "height": 20,
      "border": 3
    }
  }
}"#;

    // 1. Modern 1.20.2 – 1.21.x GUI Sprites
    for (path, data) in [
        ("assets/minecraft/textures/gui/sprites/widget/button.png", &btn_normal),
        ("assets/minecraft/textures/gui/sprites/widget/button_highlighted.png", &btn_hover),
        ("assets/minecraft/textures/gui/sprites/widget/button_disabled.png", &btn_disabled),
    ] {
        zip.start_file(path, opts).map_err(|e| e.to_string())?;
        zip.write_all(data).map_err(|e| e.to_string())?;
        zip.start_file(format!("{}.mcmeta", path), opts).map_err(|e| e.to_string())?;
        zip.write_all(nine_slice_meta.as_bytes()).map_err(|e| e.to_string())?;
    }

    // 2. Classic 1.8.9 – 1.20.1 `widgets.png` (256x256 sheet):
    // Start from the real vanilla `widgets.png` inside `client_jar` so the Language globe icon
    // at (0, 106) and all other vanilla GUI icons stay 100% intact!
    let mut widgets: RgbaImage = load_jar_png(client_jar, "assets/minecraft/textures/gui/widgets.png")
        .unwrap_or_else(|| ImageBuffer::from_pixel(256, 256, Rgba([0, 0, 0, 0])));
    if widgets.width() >= 256 && widgets.height() >= 106 {
        // Hotbar (0, 0) 182x22
        draw_box_into(&mut widgets, 0, 0, 182, 22, Rgba([10, 20, 9, 225]), Rgba([44, 88, 32, 255]));
        for slot in 1..9 {
            let sx = slot * 20 + 1;
            for y in 2..20 {
                widgets.put_pixel(sx, y, Rgba([26, 52, 20, 220]));
            }
        }
        // Hotbar active selector (0, 22) 24x24 in bright rgb(82, 165, 53)
        draw_box_into(&mut widgets, 0, 22, 24, 24, Rgba([0, 0, 0, 0]), Rgba([82, 165, 53, 255]));
        draw_box_into(&mut widgets, 1, 23, 22, 22, Rgba([0, 0, 0, 0]), Rgba([122, 206, 91, 255]));
        // Disabled button (0, 46) 200x20
        draw_box_into(&mut widgets, 0, 46, 200, 20, Rgba([36, 40, 36, 255]), Rgba([18, 22, 18, 255]));
        // Normal button (0, 66) 200x20 (sleek beveled slate matching Vynx in-game UI!)
        draw_box_into(&mut widgets, 0, 66, 200, 20, Rgba([68, 74, 68, 255]), Rgba([16, 20, 16, 255]));
        // Highlighted button (0, 86) 200x20 (vibrant Vynx Green!)
        draw_box_into(&mut widgets, 0, 86, 200, 20, Rgba([82, 165, 53, 255]), Rgba([126, 217, 98, 255]));
    }

    let widgets_png = encode_png(&widgets);
    zip.start_file("assets/minecraft/textures/gui/widgets.png", opts)
        .map_err(|e| e.to_string())?;
    zip.write_all(&widgets_png).map_err(|e| e.to_string())?;

    zip.finish().map_err(|e| e.to_string())?;

    set_resource_pack_enabled(instance_dir, THEME_PACK_NAME, true)?;
    Ok(())
}

fn draw_box_into(
    img: &mut RgbaImage,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    fill: Rgba<u8>,
    border: Rgba<u8>,
) {
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            let is_edge = x == x0 || x == x0 + w - 1 || y == y0 || y == y0 + h - 1;
            if is_edge {
                img.put_pixel(x, y, border);
            } else if fill[3] > 0 {
                img.put_pixel(x, y, fill);
            }
        }
    }
}

fn load_jar_png(client_jar: &Path, entry_path: &str) -> Option<RgbaImage> {
    let file = fs::File::open(client_jar).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    let mut entry = archive.by_name(entry_path).ok()?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).ok()?;
    image::load_from_memory(&bytes).ok().map(|i| i.to_rgba8())
}

fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    let _ = img.write_to(&mut cursor, image::ImageFormat::Png);
    cursor.into_inner()
}

/// Safely enables or disables a resource pack zip in `<instanceDir>/options.txt`.
pub fn set_resource_pack_enabled(
    instance_dir: &Path,
    pack_filename: &str,
    enable: bool,
) -> Result<(), String> {
    fs::create_dir_all(instance_dir).map_err(|e| e.to_string())?;
    let opt_path = instance_dir.join("options.txt");
    let entry_modern = format!("file/{}", pack_filename);

    let content = fs::read_to_string(&opt_path).unwrap_or_default();
    let mut lines: Vec<String> = if content.is_empty() {
        Vec::new()
    } else {
        content.lines().map(|s| s.to_string()).collect()
    };

    let mut found = false;
    for line in &mut lines {
        if let Some(rest) = line.strip_prefix("resourcePacks:") {
            found = true;
            let mut packs: Vec<String> = serde_json::from_str(rest).unwrap_or_else(|_| vec!["vanilla".to_string()]);
            packs.retain(|p| p != &entry_modern && p != pack_filename);
            if enable {
                if !packs.iter().any(|p| p == "vanilla") {
                    packs.insert(0, "vanilla".to_string());
                }
                packs.push(entry_modern.clone());
            }
            if let Ok(encoded) = serde_json::to_string(&packs) {
                *line = format!("resourcePacks:{}", encoded);
            }
            break;
        }
    }

    if !found && enable {
        lines.push(format!("resourcePacks:[\"vanilla\",\"{}\"]", entry_modern));
    }

    if !lines.is_empty() {
        let joined = format!("{}\n", lines.join("\n"));
        fs::write(&opt_path, joined).map_err(|e| format!("Failed updating options.txt: {}", e))?;
    }
    Ok(())
}
