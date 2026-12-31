use crate::i18n::Language;
use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AccountType {
    Microsoft,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub account_type: AccountType,
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub xuid: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub created_at: String,
    /// Local PNG skin path (used for Offline accounts)
    #[serde(default)]
    pub skin_path: Option<String>,
    #[serde(default)]
    pub skin_slim: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ModLoader {
    Vanilla,
    Fabric,
    Forge,
    OptiFine,
    ForgeOptiFine,
}

impl ModLoader {
    pub fn label(self) -> &'static str {
        match self {
            ModLoader::Vanilla => "Default",
            ModLoader::Fabric => "Fabric",
            ModLoader::Forge => "Forge",
            ModLoader::OptiFine => "OptiFine",
            ModLoader::ForgeOptiFine => "ForgeOptiFine",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            ModLoader::Vanilla => "Vanilla",
            ModLoader::Fabric => "Fabric",
            ModLoader::Forge => "Forge",
            ModLoader::OptiFine => "OptiFine",
            ModLoader::ForgeOptiFine => "Forge+OF",
        }
    }

    pub fn modrinth_category(self) -> Option<&'static str> {
        match self {
            ModLoader::Fabric => Some("fabric"),
            ModLoader::Forge | ModLoader::ForgeOptiFine => Some("forge"),
            _ => None,
        }
    }

    pub fn all() -> [ModLoader; 5] {
        [
            ModLoader::Vanilla,
            ModLoader::Fabric,
            ModLoader::Forge,
            ModLoader::OptiFine,
            ModLoader::ForgeOptiFine,
        ]
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InGameTheme {
    Ask,
    Vynx,
    Vanilla,
}

impl Default for InGameTheme {
    fn default() -> Self {
        InGameTheme::Ask
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallationProfile {
    pub id: String,
    pub name: String,
    pub mc_version: String,
    pub loader: ModLoader,
    #[serde(default)]
    pub resolved_version_id: Option<String>,
    #[serde(default)]
    pub custom_game_dir: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LauncherTheme {
    ForestGreen,
    ObsidianGreen,
    LightGreen,
}

impl Default for LauncherTheme {
    fn default() -> Self {
        LauncherTheme::ForestGreen
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub game_dir: String,
    pub min_ram_mb: u32,
    pub max_ram_mb: u32,
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub java_mode: String, // "auto" or "custom"
    pub custom_java_path: String,
    pub jvm_args: String,
    pub show_releases: bool,
    pub show_snapshots: bool,
    pub show_historical: bool,
    pub selected_version: Option<String>,
    #[serde(default)]
    pub selected_loader: Option<ModLoader>,
    #[serde(default)]
    pub selected_profile_id: Option<String>,
    #[serde(default)]
    pub in_game_theme: InGameTheme,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub launcher_theme: LauncherTheme,
    #[serde(default = "default_true")]
    pub auto_hide_on_launch: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let default_dir = dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(".vynxlauncher");
        Self {
            game_dir: default_dir.to_string_lossy().to_string(),
            min_ram_mb: 1024,
            max_ram_mb: 4096,
            width: 1280,
            height: 720,
            fullscreen: false,
            java_mode: "auto".to_string(),
            custom_java_path: String::new(),
            jvm_args: "-XX:+UseG1GC -XX:+UnlockExperimentalVMOptions -XX:G1NewSizePercent=20 -XX:G1ReservePercent=20 -XX:MaxGCPauseMillis=50 -XX:G1HeapRegionSize=32M".to_string(),
            show_releases: true,
            show_snapshots: false,
            show_historical: false,
            selected_version: None,
            selected_loader: Some(ModLoader::Vanilla),
            selected_profile_id: None,
            in_game_theme: InGameTheme::Ask,
            language: Language::En,
            launcher_theme: LauncherTheme::ForestGreen,
            auto_hide_on_launch: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LauncherState {
    pub settings: Settings,
    pub accounts: Vec<Account>,
    pub active_account_id: Option<String>,
    #[serde(default)]
    pub installations: Vec<InstallationProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionInfo {
    pub id: String,
    pub version_type: String,
    pub url: Option<String>,
    pub release_time: String,
    pub installed: bool,
    pub is_latest_release: bool,
    pub is_latest_snapshot: bool,
    pub java_component: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VersionCatalog {
    pub offline: bool,
    pub latest_release: Option<String>,
    #[allow(dead_code)]
    pub latest_snapshot: Option<String>,
    pub versions: Vec<VersionInfo>,
}

#[derive(Debug, Clone)]
pub struct OptiFineEntry {
    #[allow(dead_code)]
    pub mc_version: String,
    pub of_type: String,
    pub patch: String,
    pub filename: String,
}

#[derive(Debug, Clone, Default)]
pub struct LoaderAvailability {
    pub loaded: bool,
    pub fabric_games: HashSet<String>,
    pub forge_versions: HashMap<String, String>,
    pub optifine_versions: HashMap<String, OptiFineEntry>,
}

impl LoaderAvailability {
    pub fn supports(&self, mc_version: &str, loader: ModLoader) -> bool {
        match loader {
            ModLoader::Vanilla => true,
            ModLoader::Fabric => self.fabric_games.contains(mc_version),
            ModLoader::Forge => self.forge_versions.contains_key(mc_version),
            ModLoader::OptiFine => self.optifine_versions.contains_key(mc_version),
            ModLoader::ForgeOptiFine => {
                self.forge_versions.contains_key(mc_version)
                    && self.optifine_versions.contains_key(mc_version)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentType {
    Mod,
    ResourcePack,
    Shader,
    DataPack,
    Modpack,
}

impl ContentType {
    pub fn modrinth_type(self) -> &'static str {
        match self {
            ContentType::Mod => "mod",
            ContentType::ResourcePack => "resourcepack",
            ContentType::Shader => "shader",
            ContentType::DataPack => "datapack",
            ContentType::Modpack => "modpack",
        }
    }

    pub fn curseforge_class_id(self) -> u32 {
        match self {
            ContentType::Mod => 6,
            ContentType::ResourcePack => 12,
            ContentType::Shader => 6552,
            ContentType::DataPack => 6945,
            ContentType::Modpack => 4471,
        }
    }

    pub fn folder_name(self) -> &'static str {
        match self {
            ContentType::Mod => "mods",
            ContentType::ResourcePack => "resourcepacks",
            ContentType::Shader => "shaderpacks",
            ContentType::DataPack => "datapacks",
            ContentType::Modpack => "modpacks",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModSource {
    All,
    Modrinth,
    CurseForge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModSort {
    Relevance,
    Downloads,
    Updated,
    Newest,
}

#[derive(Debug, Clone)]
pub struct ModSearchItem {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub author: String,
    pub description: String,
    pub downloads: u64,
    #[allow(dead_code)]
    pub project_type: String,
    pub content_type: ContentType,
    pub source: ModSource,
    pub categories: Vec<String>,
    pub icon_url: Option<String>,
    pub cover_url: Option<String>,
    pub gallery_urls: Vec<String>,
    pub web_url: String,
}

#[derive(Debug, Clone)]
pub struct ModProjectDetail {
    pub project_id: String,
    pub source: ModSource,
    pub content_type: ContentType,
    pub title: String,
    pub author: String,
    pub description: String,
    pub body: String,
    pub downloads: u64,
    pub followers: u64,
    pub categories: Vec<String>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub icon_url: Option<String>,
    pub gallery_urls: Vec<String>,
    pub web_url: String,
}

#[derive(Debug, Clone)]
pub struct InstalledModItem {
    pub file_name: String,
    pub full_path: String,
    pub enabled: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub version_id: String,
    pub phase: String,
    pub message: String,
    pub percent: f32,
}

impl DownloadProgress {
    /// Critical phases (Java Runtime, Forge/Fabric/OptiFine patching, natives extraction, client JAR)
    /// lock the Cancel button so interrupting them cannot corrupt files.
    pub fn is_critical_phase(&self) -> bool {
        let p = self.phase.to_lowercase();
        let m = self.message.to_lowercase();
        matches!(
            p.as_str(),
            "java" | "natives" | "client" | "loader" | "forge" | "fabric" | "optifine" | "extract" | "finalize"
        ) || m.contains("java")
            || m.contains("extract")
            || m.contains("patch")
            || m.contains("processor")
            || m.contains("forge")
            || m.contains("optifine")
            || m.contains("finaliz")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Launcher,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct DetectedJava {
    pub path: String,
    pub version: String,
}
