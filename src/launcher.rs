use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use chrono::Local;
use reqwest::Client;
use serde_json::Value;

use crate::auth::strip_uuid;
use crate::downloader::{evaluate_rules, extract_natives, resolve_libraries};
use crate::i18n::Language;
use crate::java_runtime::ensure_java_runtime;
use crate::models::{Account, AccountType, DownloadProgress, InGameTheme, LogEntry, LogLevel, Settings};
use crate::resource_packs::{detect_pack_format, sync_offline_skin_pack, sync_vynx_theme_pack};
use crate::versions::resolve_merged_version_json;

static VYNX_INGAME_AGENT_JAR: &[u8] = include_bytes!("../assets/vynx-ingame.jar");

fn ensure_vynx_agent_jar(base_game_dir: &Path) -> Option<PathBuf> {
    let _ = fs::create_dir_all(base_game_dir);
    let path = base_game_dir.join("vynx-ingame.jar");
    let needs_write = match fs::read(&path) {
        Ok(existing) => existing != VYNX_INGAME_AGENT_JAR,
        Err(_) => true,
    };
    if needs_write {
        let _ = fs::write(&path, VYNX_INGAME_AGENT_JAR);
    }
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

fn substitute_vars(input: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = input.to_string();
    for (k, v) in vars {
        let token = format!("${{{}}}", k);
        if out.contains(&token) {
            out = out.replace(&token, v);
        }
    }
    out
}

fn collect_arg_array(
    arr: &[Value],
    features: &HashMap<&str, bool>,
    vars: &HashMap<&str, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            out.push(substitute_vars(s, vars));
        } else if let Some(obj) = item.as_object() {
            let rules = obj.get("rules").and_then(|r| r.as_array());
            if !evaluate_rules(rules, features) {
                continue;
            }
            if let Some(val) = obj.get("value") {
                if let Some(s) = val.as_str() {
                    out.push(substitute_vars(s, vars));
                } else if let Some(list) = val.as_array() {
                    for v in list {
                        if let Some(s) = v.as_str() {
                            out.push(substitute_vars(s, vars));
                        }
                    }
                }
            }
        }
    }
    out
}

fn split_jvm_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn classify_line(line: &str, is_stderr: bool) -> LogLevel {
    let u = line.to_uppercase();
    if is_stderr || u.contains("/ERROR]") || u.contains("EXCEPTION") || u.contains("[STDERR]") {
        LogLevel::Error
    } else if u.contains("/WARN]") || u.contains("WARNING") {
        LogLevel::Warn
    } else {
        LogLevel::Info
    }
}

pub fn make_log(level: LogLevel, text: impl Into<String>) -> LogEntry {
    LogEntry {
        time: Local::now().format("%H:%M:%S").to_string(),
        level,
        text: text.into(),
    }
}

pub async fn launch_game<FProg, FLog, FExit>(
    client: &Client,
    base_game_dir: &Path,
    instance_game_dir: &Path,
    version_id: &str,
    account: &Account,
    settings: &Settings,
    cancel: Arc<AtomicBool>,
    running_child: Arc<Mutex<Option<Child>>>,
    on_progress: Arc<FProg>,
    on_log: Arc<FLog>,
    on_exit: Arc<FExit>,
) -> Result<(), String>
where
    FProg: Fn(DownloadProgress) + Send + Sync + 'static,
    FLog: Fn(LogEntry) + Send + Sync + 'static,
    FExit: Fn(i32) + Send + Sync + 'static,
{
    let (version_json, jar_version_id) =
        resolve_merged_version_json(client, base_game_dir, version_id).await?;

    let client_jar = base_game_dir
        .join("versions")
        .join(&jar_version_id)
        .join(format!("{}.jar", jar_version_id));
    if !client_jar.exists() {
        return Err(format!("Version {} client JAR is not installed yet.", version_id));
    }

    // Resolve Java executable
    let java_exe: PathBuf =
        if settings.java_mode == "custom" && !settings.custom_java_path.trim().is_empty() {
            let p = PathBuf::from(settings.custom_java_path.trim());
            if !p.exists() {
                return Err(format!("Custom Java not found: {}", p.display()));
            }
            p
        } else {
            let comp = version_json
                .get("javaVersion")
                .and_then(|j| j.get("component"))
                .and_then(|c| c.as_str())
                .unwrap_or("jre-legacy");
            ensure_java_runtime(client, base_game_dir, version_id, comp, cancel, on_progress).await?
        };

    // Build classpath & extract natives if needed
    let resolved = resolve_libraries(&version_json, base_game_dir);
    let natives_dir = base_game_dir
        .join("versions")
        .join(&jar_version_id)
        .join("natives");
    let _ = fs::create_dir_all(&natives_dir);
    if !resolved.native_jars.is_empty() {
        let empty = fs::read_dir(&natives_dir)
            .map(|mut d| d.next().is_none())
            .unwrap_or(true);
        if empty {
            extract_natives(&resolved.native_jars, &natives_dir)?;
        }
    }

    let pack_format = detect_pack_format(&client_jar, version_id);

    let mut cp_entries = resolved.classpath;
    cp_entries.push(client_jar.clone());
    let classpath = cp_entries
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(";");

    let asset_index_id = version_json
        .get("assetIndex")
        .and_then(|a| a.get("id"))
        .and_then(|x| x.as_str())
        .or_else(|| version_json.get("assets").and_then(|x| x.as_str()))
        .unwrap_or("legacy")
        .to_string();

    let assets_root = base_game_dir.join("assets");
    let virtual_dir = assets_root.join("virtual").join(&asset_index_id);
    let is_msa = account.account_type == AccountType::Microsoft;

    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", account.username.clone());
    vars.insert("version_name", version_id.to_string());
    vars.insert("game_directory", instance_game_dir.to_string_lossy().to_string());
    vars.insert("assets_root", assets_root.to_string_lossy().to_string());
    vars.insert("game_assets", virtual_dir.to_string_lossy().to_string());
    vars.insert("assets_index_name", asset_index_id);
    vars.insert("auth_uuid", strip_uuid(&account.uuid));
    vars.insert(
        "auth_access_token",
        if is_msa { account.access_token.clone() } else { "0".to_string() },
    );
    vars.insert(
        "auth_session",
        if is_msa { account.access_token.clone() } else { "0".to_string() },
    );
    vars.insert("clientid", "0".to_string());
    vars.insert(
        "auth_xuid",
        if is_msa {
            account.xuid.clone().unwrap_or_else(|| "0".to_string())
        } else {
            "0".to_string()
        },
    );
    vars.insert("user_type", if is_msa { "msa" } else { "mojang" }.to_string());
    vars.insert(
        "version_type",
        version_json
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("release")
            .to_string(),
    );
    vars.insert("natives_directory", natives_dir.to_string_lossy().to_string());
    vars.insert("launcher_name", "VynxClient".to_string());
    vars.insert("launcher_version", "1.0.0".to_string());
    vars.insert("classpath", classpath.clone());
    vars.insert("classpath_separator", ";".to_string());
    vars.insert(
        "library_directory",
        base_game_dir.join("libraries").to_string_lossy().to_string(),
    );
    vars.insert("user_properties", "{}".to_string());
    vars.insert("resolution_width", settings.width.to_string());
    vars.insert("resolution_height", settings.height.to_string());

    let mut features: HashMap<&str, bool> = HashMap::new();
    features.insert("is_demo_user", false);
    features.insert(
        "has_custom_resolution",
        !settings.fullscreen && settings.width > 0 && settings.height > 0,
    );
    features.insert("has_quick_plays_support", false);
    features.insert("is_quick_play_singleplayer", false);
    features.insert("is_quick_play_multiplayer", false);
    features.insert("is_quick_play_realms", false);

    let min_ram = settings.min_ram_mb.max(512);
    let max_ram = settings.max_ram_mb.max(min_ram);
    let mut jvm_args = vec![format!("-Xms{}M", min_ram), format!("-Xmx{}M", max_ram)];
    jvm_args.extend(split_jvm_args(&settings.jvm_args));

    // CRITICAL FIX: For Offline accounts on MC 1.16.4 – 1.21.x, redirect Mojang authlib API hosts
    // to an unreachable RFC-2606 domain so Minecraft cleanly falls back to OfflineSocialInteractions
    // (keeping Multiplayer & Chat ENABLED instead of locking Multiplayer after HTTP 401!).
    if !is_msa {
        jvm_args.push("-Dminecraft.api.env=custom".to_string());
        jvm_args.push("-Dminecraft.api.auth.host=https://invalid.invalid".to_string());
        jvm_args.push("-Dminecraft.api.account.host=https://invalid.invalid".to_string());
        jvm_args.push("-Dminecraft.api.profiles.host=https://invalid.invalid".to_string());
        jvm_args.push("-Dminecraft.api.session.host=https://invalid.invalid".to_string());
        jvm_args.push("-Dminecraft.api.services.host=https://invalid.invalid".to_string());
    }

    // Sync explicit in-game theme setting if user forced Vynx/Vanilla in Settings,
    // otherwise leave vynx_ui_mode.txt controlled interactively inside Minecraft!
    let mode_file = instance_game_dir.join("vynx_ui_mode.txt");
    match settings.in_game_theme {
        InGameTheme::Vynx => {
            let _ = fs::create_dir_all(instance_game_dir);
            let _ = fs::write(&mode_file, "vynx");
        }
        InGameTheme::Vanilla => {
            let _ = fs::create_dir_all(instance_game_dir);
            let _ = fs::write(&mode_file, "vanilla");
        }
        InGameTheme::Ask => {}
    }

    // Inject Vynx Client In-Game UI Java Agent (real TitleScreen modification + in-game UI chooser!)
    if let Some(agent_jar) = ensure_vynx_agent_jar(base_game_dir) {
        jvm_args.push(format!("-javaagent:{}", agent_jar.display()));
        jvm_args.push(format!("-Dvynx.gamedir={}", instance_game_dir.display()));
        jvm_args.push(format!(
            "-Dvynx.lang={}",
            match settings.language {
                Language::Vi => "vi",
                Language::En => "en",
                Language::Zh => "zh",
            }
        ));
        jvm_args.push(format!("-Dvynx.player={}", account.username));
        jvm_args.push(format!("-Dvynx.version={}", version_id));
    }

    if let Some(jvm_arr) = version_json
        .get("arguments")
        .and_then(|a| a.get("jvm"))
        .and_then(|j| j.as_array())
    {
        jvm_args.extend(collect_arg_array(jvm_arr, &features, &vars));
    } else {
        jvm_args.push(format!("-Djava.library.path={}", natives_dir.display()));
        jvm_args.push("-Dminecraft.launcher.brand=VynxClient".to_string());
        jvm_args.push("-cp".to_string());
        jvm_args.push(classpath);
    }

    let mut game_args = Vec::new();
    if let Some(game_arr) = version_json
        .get("arguments")
        .and_then(|a| a.get("game"))
        .and_then(|g| g.as_array())
    {
        game_args.extend(collect_arg_array(game_arr, &features, &vars));
    } else if let Some(legacy_str) = version_json.get("minecraftArguments").and_then(|m| m.as_str()) {
        for tok in legacy_str.split_whitespace() {
            game_args.push(substitute_vars(tok, &vars));
        }
        if !settings.fullscreen {
            game_args.push("--width".to_string());
            game_args.push(settings.width.to_string());
            game_args.push("--height".to_string());
            game_args.push(settings.height.to_string());
        }
    }

    if settings.fullscreen && !game_args.iter().any(|a| a == "--fullscreen") {
        game_args.push("--fullscreen".to_string());
    }

    let main_class = version_json
        .get("mainClass")
        .and_then(|m| m.as_str())
        .ok_or_else(|| format!("Version {} missing mainClass.", version_id))?;

    let mut full_args = jvm_args;
    full_args.push(main_class.to_string());
    full_args.extend(game_args);

    fs::create_dir_all(instance_game_dir).map_err(|e| e.to_string())?;

    // Sync local offline skin resource pack (auto-matched pack_format for every MC version!)
    if account.account_type == AccountType::Offline {
        if let Err(e) = sync_offline_skin_pack(instance_game_dir, account.skin_path.as_deref(), pack_format) {
            on_log(make_log(LogLevel::Warn, format!("Skin pack warning: {}", e)));
        } else if account.skin_path.is_some() {
            on_log(make_log(LogLevel::Launcher, "Applied local offline skin resource pack."));
        }
    } else {
        let _ = sync_offline_skin_pack(instance_game_dir, None, pack_format);
    }

    // Sync Vynx Client resource pack (hotbar + pause menu buttons) whenever in-game mode is Vynx
    let saved_in_game_mode = fs::read_to_string(&mode_file)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let enable_vynx_pack = saved_in_game_mode == "vynx" || settings.in_game_theme == InGameTheme::Vynx;
    if let Err(e) = sync_vynx_theme_pack(instance_game_dir, &client_jar, enable_vynx_pack, pack_format) {
        on_log(make_log(LogLevel::Warn, format!("Theme pack warning: {}", e)));
    } else if enable_vynx_pack {
        on_log(make_log(
            LogLevel::Launcher,
            format!("Applied Vynx Client In-Game UI Theme (pack_format {}).", pack_format),
        ));
    }

    on_log(make_log(
        LogLevel::Launcher,
        format!(
            "Launching {} as {} ({})",
            version_id,
            account.username,
            if is_msa { "Microsoft" } else { "Offline Alt" }
        ),
    ));
    on_log(make_log(
        LogLevel::Launcher,
        format!(
            "Java: {} | RAM: {}–{} MB | Dir: {}",
            java_exe.display(),
            min_ram,
            max_ram,
            instance_game_dir.display()
        ),
    ));

    let mut cmd = Command::new(&java_exe);
    cmd.args(&full_args)
        .current_dir(instance_game_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start Java process: {}", e))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    {
        let mut guard = running_child.lock().unwrap();
        *guard = Some(child);
    }

    if let Some(out) = stdout {
        let log_cb = on_log.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    log_cb(make_log(classify_line(&line, false), line));
                }
            }
        });
    }

    if let Some(err) = stderr {
        let log_cb = on_log.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    log_cb(make_log(classify_line(&line, true), line));
                }
            }
        });
    }

    let child_arc = running_child.clone();
    let vid = version_id.to_string();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let mut guard = child_arc.lock().unwrap();
        match guard.as_mut() {
            Some(c) => match c.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(0);
                    *guard = None;
                    drop(guard);
                    on_log(make_log(
                        LogLevel::Launcher,
                        format!("{} exited with code {}.", vid, code),
                    ));
                    on_exit(code);
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    *guard = None;
                    drop(guard);
                    on_exit(-1);
                    break;
                }
            },
            None => {
                drop(guard);
                on_exit(0);
                break;
            }
        }
    });

    Ok(())
}
