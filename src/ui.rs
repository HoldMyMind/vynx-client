use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily,
    FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextFormat,
    TextureHandle, TextureOptions, Ui, Vec2, ViewportCommand,
};
use image::RgbaImage;
use reqwest::Client;

use crate::auth::{
    build_offline_account, complete_microsoft_login, create_offline_uuid, ensure_fresh_account,
    microsoft_login_url, validate_username,
};
use crate::i18n::{strings, Language};
use crate::java_runtime::detect_local_javas;
use crate::launcher::{launch_game, make_log};
use crate::loaders::{fetch_loader_availability, install_with_loader};
use crate::models::{
    Account, AccountType, ContentType, DetectedJava, DownloadProgress, InGameTheme,
    InstallationProfile, InstalledModItem, LauncherState, LauncherTheme, LoaderAvailability,
    LogEntry, LogLevel, ModLoader, ModProjectDetail, ModSearchItem, ModSort, ModSource,
    VersionCatalog, VersionInfo,
};
use crate::mods::{
    delete_mod, fetch_image_resized, fetch_mod_icon, fetch_project_detail, import_local_mod,
    install_content_item, install_modrinth_modpack, list_installed_mods, search_content,
    toggle_mod,
};
use crate::resource_packs::{download_skin_from_url_or_name, load_skin_rgba};
use crate::skin_editor::{SkinEditorAction, SkinEditorState};
use crate::store::{
    default_minecraft_dir, get_active_account, load_state, remove_account, save_state,
    upsert_account,
};
use crate::versions::{delete_version, load_version_catalog};

#[cfg(target_os = "windows")]
mod win_window {
    use std::sync::atomic::{AtomicIsize, Ordering};

    static LAUNCHER_HWND: AtomicIsize = AtomicIsize::new(0);

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    extern "system" fn enum_cb(hwnd: isize, target_pid: isize) -> i32 {
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid as isize == target_pid && IsWindowVisible(hwnd) != 0 {
                LAUNCHER_HWND.store(hwnd, Ordering::SeqCst);
                return 0;
            }
        }
        1
    }

    pub fn capture_hwnd() {
        let pid = std::process::id() as isize;
        unsafe {
            EnumWindows(enum_cb, pid);
        }
    }

    pub fn hide_launcher() {
        capture_hwnd();
        let hwnd = LAUNCHER_HWND.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                ShowWindow(hwnd, 0); // SW_HIDE
            }
        }
    }

    pub fn restore_launcher() {
        let hwnd = LAUNCHER_HWND.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                ShowWindow(hwnd, 9); // SW_RESTORE
                ShowWindow(hwnd, 5); // SW_SHOW
                SetForegroundWindow(hwnd);
                PostMessageW(hwnd, 0x000F, 0, 0); // WM_PAINT to wake eframe immediately
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win_window {
    pub fn capture_hwnd() {}
    pub fn hide_launcher() {}
    pub fn restore_launcher() {}
}

// ============================================================================
// Vynx Client — Monochrome Enveloping Green Palette (rgb(82, 165, 53))
// ============================================================================

const VYNX_GREEN: Color32 = Color32::from_rgb(82, 165, 53);
const VYNX_GREEN_HOVER: Color32 = Color32::from_rgb(97, 186, 65);
const VYNX_GREEN_ACTIVE: Color32 = Color32::from_rgb(66, 138, 41);
const VYNX_GREEN_TOP: Color32 = Color32::from_rgb(122, 206, 91);
const VYNX_GREEN_BOTTOM: Color32 = Color32::from_rgb(44, 102, 26);
const VYNX_GREEN_LIGHT: Color32 = Color32::from_rgb(144, 224, 114);

#[derive(Clone, Copy)]
struct ThemePalette {
    is_light: bool,
    bg_deep: Color32,
    bg_sidebar: Color32,
    bg_hero_sky: Color32,
    bg_panel: Color32,
    bg_card: Color32,
    bg_hover: Color32,
    bg_active_nav: Color32,
    bg_inset: Color32,
    border_dark: Color32,
    border_line: Color32,
    border_bright: Color32,
    text_main: Color32,
    text_sub: Color32,
    text_muted: Color32,
    accent_text: Color32,
    hero_hill_far: Color32,
    hero_hill_far_top: Color32,
    hero_hill_mid: Color32,
    hero_hill_mid_top: Color32,
    hero_hill_near: Color32,
    hero_sun_glow: Color32,
}

static ACTIVE_THEME_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn set_active_theme(t: LauncherTheme) {
    let id = match t {
        LauncherTheme::ForestGreen => 0,
        LauncherTheme::ObsidianGreen => 1,
        LauncherTheme::LightGreen => 2,
    };
    ACTIVE_THEME_ID.store(id, Ordering::Relaxed);
}

fn pal() -> ThemePalette {
    match ACTIVE_THEME_ID.load(Ordering::Relaxed) {
        1 => ThemePalette {
            // Obsidian Black + Vynx Green
            is_light: false,
            bg_deep: Color32::from_rgb(10, 10, 12),
            bg_sidebar: Color32::from_rgb(14, 14, 17),
            bg_hero_sky: Color32::from_rgb(13, 15, 14),
            bg_panel: Color32::from_rgb(19, 19, 23),
            bg_card: Color32::from_rgb(27, 28, 32),
            bg_hover: Color32::from_rgb(36, 40, 38),
            bg_active_nav: Color32::from_rgb(22, 36, 21),
            bg_inset: Color32::from_rgb(7, 7, 9),
            border_dark: Color32::from_rgb(24, 25, 29),
            border_line: Color32::from_rgb(40, 44, 42),
            border_bright: Color32::from_rgb(66, 128, 50),
            text_main: Color32::from_rgb(244, 246, 244),
            text_sub: Color32::from_rgb(180, 188, 180),
            text_muted: Color32::from_rgb(114, 124, 114),
            accent_text: Color32::from_rgb(134, 224, 104),
            hero_hill_far: Color32::from_rgb(24, 30, 24),
            hero_hill_far_top: Color32::from_rgb(42, 68, 36),
            hero_hill_mid: Color32::from_rgb(17, 22, 17),
            hero_hill_mid_top: Color32::from_rgb(34, 58, 28),
            hero_hill_near: Color32::from_rgb(11, 14, 11),
            hero_sun_glow: Color32::from_rgb(26, 48, 22),
        },
        2 => ThemePalette {
            // Crisp White + Vynx Green
            is_light: true,
            bg_deep: Color32::from_rgb(243, 247, 242),
            bg_sidebar: Color32::from_rgb(233, 240, 231),
            bg_hero_sky: Color32::from_rgb(222, 238, 217),
            bg_panel: Color32::from_rgb(255, 255, 255),
            bg_card: Color32::from_rgb(240, 246, 238),
            bg_hover: Color32::from_rgb(224, 238, 219),
            bg_active_nav: Color32::from_rgb(212, 235, 205),
            bg_inset: Color32::from_rgb(236, 242, 234),
            border_dark: Color32::from_rgb(208, 220, 204),
            border_line: Color32::from_rgb(180, 202, 174),
            border_bright: Color32::from_rgb(82, 165, 53),
            text_main: Color32::from_rgb(18, 28, 16),
            text_sub: Color32::from_rgb(56, 76, 52),
            text_muted: Color32::from_rgb(102, 124, 96),
            accent_text: Color32::from_rgb(46, 122, 26),
            hero_hill_far: Color32::from_rgb(176, 214, 165),
            hero_hill_far_top: Color32::from_rgb(122, 192, 98),
            hero_hill_mid: Color32::from_rgb(142, 196, 126),
            hero_hill_mid_top: Color32::from_rgb(92, 172, 66),
            hero_hill_near: Color32::from_rgb(104, 172, 82),
            hero_sun_glow: Color32::from_rgb(188, 226, 174),
        },
        _ => ThemePalette {
            // Default: Monochrome Enveloping Forest Green
            is_light: false,
            bg_deep: Color32::from_rgb(7, 12, 6),
            bg_sidebar: Color32::from_rgb(10, 17, 8),
            bg_hero_sky: Color32::from_rgb(13, 24, 10),
            bg_panel: Color32::from_rgb(15, 27, 12),
            bg_card: Color32::from_rgb(20, 36, 16),
            bg_hover: Color32::from_rgb(27, 49, 22),
            bg_active_nav: Color32::from_rgb(22, 42, 17),
            bg_inset: Color32::from_rgb(6, 10, 5),
            border_dark: Color32::from_rgb(18, 33, 14),
            border_line: Color32::from_rgb(30, 54, 24),
            border_bright: Color32::from_rgb(48, 86, 38),
            text_main: Color32::from_rgb(242, 250, 240),
            text_sub: Color32::from_rgb(176, 200, 170),
            text_muted: Color32::from_rgb(108, 138, 101),
            accent_text: Color32::from_rgb(144, 224, 114),
            hero_hill_far: Color32::from_rgb(26, 54, 19),
            hero_hill_far_top: Color32::from_rgb(42, 88, 30),
            hero_hill_mid: Color32::from_rgb(18, 38, 13),
            hero_hill_mid_top: Color32::from_rgb(32, 68, 22),
            hero_hill_near: Color32::from_rgb(11, 23, 8),
            hero_sun_glow: Color32::from_rgb(28, 60, 20),
        },
    }
}

const WARN_AMBER: Color32 = Color32::from_rgb(240, 184, 82);
const ERR_RED: Color32 = Color32::from_rgb(235, 96, 106);
const ERR_BTN: Color32 = Color32::from_rgb(182, 44, 54);
const ERR_BTN_TOP: Color32 = Color32::from_rgb(214, 78, 88);
const ERR_BTN_BOTTOM: Color32 = Color32::from_rgb(122, 24, 32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Play,
    Installations,
    Mods,
    Accounts,
    Logs,
    Settings,
}

impl Tab {
    fn index(self) -> usize {
        match self {
            Tab::Play => 0,
            Tab::Installations => 1,
            Tab::Mods => 2,
            Tab::Accounts => 3,
            Tab::Logs => 4,
            Tab::Settings => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModsSubTab {
    Browse(ContentType),
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    Launcher,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
struct PendingLaunch {
    mc_version: String,
    loader: ModLoader,
    profile_id: Option<String>,
    custom_instance_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct CrashReportData {
    version_id: String,
    exit_code: i32,
    diagnosis_title: String,
    diagnosis_hint: String,
    report_text: String,
    crash_dir: PathBuf,
}

enum BgEvent {
    CatalogLoaded(VersionCatalog),
    LoadersLoaded(LoaderAvailability),
    Progress(Option<DownloadProgress>),
    InstallDone {
        profile_id: Option<String>,
        result: Result<String, String>,
    },
    LaunchStarted {
        profile_id: Option<String>,
        resolved_id: String,
    },
    LaunchError(String),
    GameExited(i32),
    Log(LogEntry),
    MsLoginResult(Result<Account, String>),
    AccountRefreshed(Account),
    JavasDetected(Vec<DetectedJava>),
    ModsSearchLoaded(Result<Vec<ModSearchItem>, String>),
    ModIconLoaded {
        project_id: String,
        img: RgbaImage,
    },
    ModCoverLoaded {
        project_id: String,
        img: RgbaImage,
    },
    ModDetailLoaded(Result<ModProjectDetail, String>),
    ModGalleryImageLoaded {
        url: String,
        img: RgbaImage,
    },
    ModInstallDone(Result<String, String>),
    ModpackInstallDone(Result<InstallationProfile, String>),
    SkinUrlLoaded(Result<(String, RgbaImage), String>),
}

pub struct VynxClientApp {
    rt: tokio::runtime::Runtime,
    http: Client,
    state: LauncherState,

    tab: Tab,
    catalog: VersionCatalog,
    loaders: LoaderAvailability,
    refreshing_catalog: bool,
    account_dropdown_open: bool,
    version_dropdown_open: bool,

    // Welcome screen
    welcome_offline_open: bool,
    welcome_alt_input: String,
    welcome_alt_error: Option<String>,

    // Installations
    row_loader_choices: HashMap<String, ModLoader>,
    search_query: String,
    filter_installed_only: bool,
    visible_limit: usize,

    new_inst_open: bool,
    new_inst_name: String,
    new_inst_version: String,
    new_inst_loader: ModLoader,
    new_inst_separate_dir: bool,
    new_inst_ver_search: String,
    new_inst_show_snapshots: bool,

    // Smooth 3D mouse-tracking parallax offset [-1.0 .. 1.0]
    parallax_x: f32,
    parallax_y: f32,

    // Mods, Resource Packs, Shaders, Data Packs & Modpacks (Modrinth + CurseForge)
    mods_subtab: ModsSubTab,
    mods_source: ModSource,
    mods_category: Option<String>,
    mods_sort: ModSort,
    mods_grid_view: bool,
    mods_query: String,
    mods_filter_active_ver: bool,
    mods_searching: bool,
    mods_results: Vec<ModSearchItem>,
    mods_busy_id: Option<String>,
    installed_mods: Vec<InstalledModItem>,
    installed_folder_type: ContentType,
    mod_icon_textures: HashMap<String, TextureHandle>,
    mod_icon_requested: HashSet<String>,
    mod_cover_textures: HashMap<String, TextureHandle>,
    mod_cover_requested: HashSet<String>,

    // Mod Details + Gallery Modal
    mod_detail_item: Option<ModSearchItem>,
    mod_detail_data: Option<ModProjectDetail>,
    mod_detail_loading: bool,
    mod_detail_gallery_idx: usize,
    mod_gallery_textures: HashMap<String, TextureHandle>,
    mod_gallery_requested: HashSet<String>,

    // Auto-hide + TLauncher-style Crash Handler state
    user_stopped_game: bool,
    last_launch_req: Option<PendingLaunch>,
    last_launch_instance_dir: Option<PathBuf>,
    crash_report: Option<CrashReportData>,

    // In-Game Theme prompt
    theme_prompt_pending: Option<PendingLaunch>,
    theme_prompt_remember: bool,

    // Offline Skin Editor + cached head textures + brand logo texture
    skin_editor: SkinEditorState,
    head_textures: HashMap<String, TextureHandle>,
    brand_logo_tex: Option<TextureHandle>,

    // Download & Game status
    download_progress: Option<DownloadProgress>,
    cancel_flag: Arc<AtomicBool>,
    running_child: Arc<Mutex<Option<Child>>>,
    running_version: Option<String>,

    // Logs
    logs: Vec<LogEntry>,
    log_filter: LogFilter,
    auto_scroll_logs: bool,

    // Modals
    add_alt_open: bool,
    alt_input: String,
    alt_error: Option<String>,
    rename_alt_id: Option<String>,

    ms_modal_open: bool,
    ms_url_input: String,
    ms_busy: bool,
    ms_error: Option<String>,

    confirm_delete_version: Option<String>,
    confirm_delete_profile: Option<String>,
    confirm_remove_account: Option<String>,

    detected_javas: Vec<DetectedJava>,
    toast: Option<(String, bool, std::time::Instant)>,

    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
}

impl VynxClientApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let state = load_state();
        set_active_theme(state.settings.launcher_theme);
        install_clean_segoe_fonts(&cc.egui_ctx);
        apply_vynx_green_style(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to create Tokio runtime");

        let http = Client::builder()
            .user_agent("VynxClient/1.0.0")
            .build()
            .expect("Failed to create HTTP client");

        let (tx, rx) = mpsc::channel();

        let brand_logo_tex = image::load_from_memory(include_bytes!("../assets/vynx_icon_256.png"))
            .ok()
            .map(|img| {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
                cc.egui_ctx.load_texture("vynx_brand_logo", ci, TextureOptions::LINEAR)
            });

        let mut app = Self {
            rt,
            http,
            state,
            tab: Tab::Play,
            catalog: VersionCatalog {
                offline: false,
                latest_release: None,
                latest_snapshot: None,
                versions: Vec::new(),
            },
            loaders: LoaderAvailability::default(),
            refreshing_catalog: false,
            account_dropdown_open: false,
            version_dropdown_open: false,
            welcome_offline_open: false,
            welcome_alt_input: String::new(),
            welcome_alt_error: None,
            row_loader_choices: HashMap::new(),
            search_query: String::new(),
            filter_installed_only: false,
            visible_limit: 80,
            new_inst_open: false,
            new_inst_name: String::new(),
            new_inst_version: String::new(),
            new_inst_loader: ModLoader::Vanilla,
            new_inst_separate_dir: false,
            new_inst_ver_search: String::new(),
            new_inst_show_snapshots: false,
            parallax_x: 0.0,
            parallax_y: 0.0,
            mods_subtab: ModsSubTab::Browse(ContentType::Mod),
            mods_source: ModSource::All,
            mods_category: None,
            mods_sort: ModSort::Downloads,
            mods_grid_view: true,
            mods_query: String::new(),
            mods_filter_active_ver: true,
            mods_searching: false,
            mods_results: Vec::new(),
            mods_busy_id: None,
            installed_mods: Vec::new(),
            installed_folder_type: ContentType::Mod,
            mod_icon_textures: HashMap::new(),
            mod_icon_requested: HashSet::new(),
            mod_cover_textures: HashMap::new(),
            mod_cover_requested: HashSet::new(),
            mod_detail_item: None,
            mod_detail_data: None,
            mod_detail_loading: false,
            mod_detail_gallery_idx: 0,
            mod_gallery_textures: HashMap::new(),
            mod_gallery_requested: HashSet::new(),
            user_stopped_game: false,
            last_launch_req: None,
            last_launch_instance_dir: None,
            crash_report: None,
            theme_prompt_pending: None,
            theme_prompt_remember: true,
            skin_editor: SkinEditorState::default(),
            head_textures: HashMap::new(),
            brand_logo_tex,
            download_progress: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            running_child: Arc::new(Mutex::new(None)),
            running_version: None,
            logs: vec![make_log(LogLevel::Launcher, "Vynx Client initialized.")],
            log_filter: LogFilter::All,
            auto_scroll_logs: true,
            add_alt_open: false,
            alt_input: String::new(),
            alt_error: None,
            rename_alt_id: None,
            ms_modal_open: false,
            ms_url_input: String::new(),
            ms_busy: false,
            ms_error: None,
            confirm_delete_version: None,
            confirm_delete_profile: None,
            confirm_remove_account: None,
            detected_javas: Vec::new(),
            toast: None,
            tx,
            rx,
        };

        app.rebuild_all_head_textures(&cc.egui_ctx);
        app.trigger_catalog_refresh(&cc.egui_ctx);
        app.trigger_loader_refresh(&cc.egui_ctx);
        app.trigger_detect_javas(&cc.egui_ctx);
        app.refresh_installed_mods();
        app
    }

    fn show_toast(&mut self, msg: impl Into<String>, is_err: bool) {
        self.toast = Some((msg.into(), is_err, std::time::Instant::now()));
    }

    fn draw_brand_logo(&self, painter: &egui::Painter, rect: Rect) {
        if let Some(ref tex) = self.brand_logo_tex {
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            draw_big_stepped_v(painter, rect);
        }
    }

    fn rebuild_all_head_textures(&mut self, ctx: &egui::Context) {
        self.head_textures.clear();
        for acc in &self.state.accounts {
            if let Some(ref p) = acc.skin_path {
                if let Some(img) = load_skin_rgba(p) {
                    let tex = build_head_texture(ctx, &acc.id, &img);
                    self.head_textures.insert(acc.id.clone(), tex);
                }
            }
        }
    }

    fn update_single_head_texture(&mut self, ctx: &egui::Context, account_id: &str, path: Option<&str>) {
        if let Some(p) = path {
            if let Some(img) = load_skin_rgba(p) {
                let tex = build_head_texture(ctx, account_id, &img);
                self.head_textures.insert(account_id.to_string(), tex);
                return;
            }
        }
        self.head_textures.remove(account_id);
    }

    fn trigger_catalog_refresh(&mut self, ctx: &egui::Context) {
        self.refreshing_catalog = true;
        let client = self.http.clone();
        let game_dir = PathBuf::from(&self.state.settings.game_dir);
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        self.rt.spawn(async move {
            let cat = load_version_catalog(&client, &game_dir).await;
            let _ = tx.send(BgEvent::CatalogLoaded(cat));
            ctx.request_repaint();
        });
    }

    fn trigger_loader_refresh(&mut self, ctx: &egui::Context) {
        let client = self.http.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            let avail = fetch_loader_availability(&client).await;
            let _ = tx.send(BgEvent::LoadersLoaded(avail));
            ctx.request_repaint();
        });
    }

    fn trigger_detect_javas(&mut self, ctx: &egui::Context) {
        let game_dir = PathBuf::from(&self.state.settings.game_dir);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let list = detect_local_javas(&game_dir);
            let _ = tx.send(BgEvent::JavasDetected(list));
            ctx.request_repaint();
        });
    }

    fn active_loader(&self) -> ModLoader {
        self.state.settings.selected_loader.unwrap_or(ModLoader::Vanilla)
    }

    fn active_profile(&self) -> Option<&InstallationProfile> {
        let pid = self.state.settings.selected_profile_id.as_deref()?;
        self.state.installations.iter().find(|p| p.id == pid)
    }

    fn active_mc_version_and_loader(&self) -> (Option<String>, ModLoader, Option<String>, Option<PathBuf>) {
        if let Some(prof) = self.active_profile() {
            let custom_dir = prof.custom_game_dir.as_ref().map(PathBuf::from);
            return (Some(prof.mc_version.clone()), prof.loader, Some(prof.id.clone()), custom_dir);
        }
        let ver = self
            .state
            .settings
            .selected_version
            .clone()
            .or_else(|| self.catalog.versions.first().map(|v| v.id.clone()));
        (ver, self.active_loader(), None, None)
    }

    fn active_instance_dir(&self) -> PathBuf {
        let (_, _, _, custom_dir) = self.active_mc_version_and_loader();
        custom_dir.unwrap_or_else(|| PathBuf::from(&self.state.settings.game_dir))
    }

    fn active_mods_dir(&self) -> PathBuf {
        self.active_instance_dir().join("mods")
    }

    fn active_content_dir(&self, ct: ContentType) -> PathBuf {
        self.active_instance_dir().join(ct.folder_name())
    }

    fn refresh_installed_mods(&mut self) {
        self.installed_mods = list_installed_mods(&self.active_content_dir(self.installed_folder_type));
    }

    fn trigger_mods_search(&mut self, ctx: &egui::Context) {
        let content_type = match self.mods_subtab {
            ModsSubTab::Browse(ct) => ct,
            ModsSubTab::Installed => {
                self.refresh_installed_mods();
                return;
            }
        };
        self.mods_searching = true;
        let client = self.http.clone();
        let query = self.mods_query.clone();
        let source = self.mods_source;
        let category = self.mods_category.clone();
        let sort = self.mods_sort;
        let (mc_ver, loader, _, _) = self.active_mc_version_and_loader();
        let ver_filter = if self.mods_filter_active_ver { mc_ver } else { None };
        let loader_filter = if self.mods_filter_active_ver && content_type == ContentType::Mod {
            Some(loader)
        } else {
            None
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        self.rt.spawn(async move {
            let res = search_content(
                &client,
                &query,
                content_type,
                source,
                category.as_deref(),
                sort,
                ver_filter.as_deref(),
                loader_filter,
            )
            .await;
            let _ = tx.send(BgEvent::ModsSearchLoaded(res));
            ctx.request_repaint();
        });
    }

    fn open_mod_detail(&mut self, item: ModSearchItem, ctx: &egui::Context) {
        self.mod_detail_item = Some(item.clone());
        self.mod_detail_data = None;
        self.mod_detail_loading = true;
        self.mod_detail_gallery_idx = 0;

        let client = self.http.clone();
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            let res = fetch_project_detail(&client, &item).await;
            let _ = tx.send(BgEvent::ModDetailLoaded(res));
            ctx_c.request_repaint();
        });
    }

    fn request_gallery_image(&mut self, url: &str, ctx: &egui::Context) {
        if self.mod_gallery_textures.contains_key(url) || !self.mod_gallery_requested.insert(url.to_string()) {
            return;
        }
        let client = self.http.clone();
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        let url_s = url.to_string();
        self.rt.spawn(async move {
            if let Some(img) = fetch_image_resized(&client, &url_s, 680, 380).await {
                let _ = tx.send(BgEvent::ModGalleryImageLoaded { url: url_s, img });
                ctx_c.request_repaint();
            }
        });
    }

    fn trigger_install_mod(&mut self, item: ModSearchItem, ctx: &egui::Context) {
        if self.mods_busy_id.is_some() || self.download_progress.is_some() {
            self.show_toast("Another download is already running.", true);
            return;
        }
        if item.content_type == ContentType::Modpack && item.source == ModSource::Modrinth {
            self.trigger_install_modpack(item, ctx);
            return;
        }
        self.mods_busy_id = Some(item.project_id.clone());
        let client = self.http.clone();
        let (mc_ver, loader, _, _) = self.active_mc_version_and_loader();
        let inst_dir = self.active_instance_dir();
        let cancel = Arc::new(AtomicBool::new(false));
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        self.rt.spawn(async move {
            let res = install_content_item(&client, &item, mc_ver.as_deref(), Some(loader), &inst_dir, &cancel).await;
            let _ = tx.send(BgEvent::ModInstallDone(res));
            ctx.request_repaint();
        });
    }

    fn trigger_install_modpack(&mut self, item: ModSearchItem, ctx: &egui::Context) {
        if self.download_progress.is_some() || self.mods_busy_id.is_some() {
            self.show_toast("Another download is already running.", true);
            return;
        }
        self.mods_busy_id = Some(item.project_id.clone());
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let client = self.http.clone();
        let base_dir = PathBuf::from(&self.state.settings.game_dir);
        let (mc_ver, _, _, _) = self.active_mc_version_and_loader();
        let ver_hint = if self.mods_filter_active_ver { mc_ver } else { None };
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();

        self.rt.spawn(async move {
            let tx_p = tx.clone();
            let ctx_p = ctx_c.clone();
            let cb = Arc::new(move |p: DownloadProgress| {
                let _ = tx_p.send(BgEvent::Progress(Some(p)));
                ctx_p.request_repaint();
            });
            let res = install_modrinth_modpack(&client, &item.project_id, &item.slug, &item.title, ver_hint.as_deref(), &base_dir, cancel, cb).await;
            let _ = tx.send(BgEvent::Progress(None));
            let _ = tx.send(BgEvent::ModpackInstallDone(res));
            ctx_c.request_repaint();
        });
    }

    fn find_installed_loader_version(&self, mc_version: &str, loader: ModLoader) -> Option<String> {
        let base_dir = PathBuf::from(&self.state.settings.game_dir);
        let versions_dir = base_dir.join("versions");
        match loader {
            ModLoader::Vanilla => {
                let jar = versions_dir.join(mc_version).join(format!("{}.jar", mc_version));
                if jar.exists() { Some(mc_version.to_string()) } else { None }
            }
            ModLoader::Fabric => {
                let suffix = format!("-{}", mc_version);
                self.catalog.versions.iter().find(|v| v.installed && v.id.starts_with("fabric-loader-") && v.id.ends_with(&suffix)).map(|v| v.id.clone())
            }
            ModLoader::Forge | ModLoader::ForgeOptiFine => {
                let prefix = format!("{}-forge-", mc_version);
                self.catalog.versions.iter().find(|v| v.installed && v.id.starts_with(&prefix)).map(|v| v.id.clone())
            }
            ModLoader::OptiFine => {
                let prefix = format!("{}-OptiFine_", mc_version);
                self.catalog.versions.iter().find(|v| v.installed && v.id.starts_with(&prefix)).map(|v| v.id.clone())
            }
        }
    }

    fn trigger_install_with_loader(
        &mut self,
        mc_version: String,
        loader: ModLoader,
        profile_id: Option<String>,
        custom_instance_dir: Option<PathBuf>,
        ctx: &egui::Context,
    ) {
        if self.download_progress.is_some() {
            self.show_toast("Another download is already in progress.", true);
            return;
        }
        if !self.loaders.supports(&mc_version, loader) && self.loaders.loaded {
            self.show_toast(format!("{} is not available for Minecraft {}.", loader.label(), mc_version), true);
            return;
        }

        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let client = self.http.clone();
        let base_dir = PathBuf::from(&self.state.settings.game_dir);
        let inst_dir = custom_instance_dir.unwrap_or_else(|| base_dir.clone());
        let settings = self.state.settings.clone();
        let avail = self.loaders.clone();
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();

        let _ = self.tx.send(BgEvent::Log(make_log(
            LogLevel::Launcher,
            format!("Installing Minecraft {} ({})...", mc_version, loader.label()),
        )));

        self.rt.spawn(async move {
            let tx_p = tx.clone();
            let ctx_p = ctx_c.clone();
            let cb = Arc::new(move |p: DownloadProgress| {
                let _ = tx_p.send(BgEvent::Progress(Some(p)));
                ctx_p.request_repaint();
            });
            let res = install_with_loader(&client, &base_dir, &inst_dir, &mc_version, loader, &avail, &settings, cancel, cb).await;
            let _ = tx.send(BgEvent::Progress(None));
            match &res {
                Ok(resolved_id) => {
                    let _ = tx.send(BgEvent::Log(make_log(LogLevel::Launcher, format!("Installed {} ({}).", resolved_id, loader.label()))));
                }
                Err(e) => {
                    let _ = tx.send(BgEvent::Log(make_log(LogLevel::Error, format!("Install failed: {}", e))));
                }
            }
            let _ = tx.send(BgEvent::InstallDone { profile_id, result: res });
            ctx_c.request_repaint();
        });
    }

    fn request_play_with_loader(
        &mut self,
        mc_version: String,
        loader: ModLoader,
        profile_id: Option<String>,
        custom_instance_dir: Option<PathBuf>,
        ctx: &egui::Context,
    ) {
        if self.running_version.is_some() || self.download_progress.is_some() {
            return;
        }
        if get_active_account(&self.state).is_none() {
            self.tab = Tab::Accounts;
            return;
        }

        // Launch directly into Minecraft — the in-game Vynx Agent will prompt for
        // Vynx Client UI vs Minecraft Original right inside Minecraft's Title Screen!
        let theme = self.state.settings.in_game_theme;
        self.execute_play_with_loader(mc_version, loader, profile_id, custom_instance_dir, theme, ctx);
    }

    fn execute_play_with_loader(
        &mut self,
        mc_version: String,
        loader: ModLoader,
        profile_id: Option<String>,
        custom_instance_dir: Option<PathBuf>,
        chosen_theme: InGameTheme,
        ctx: &egui::Context,
    ) {
        let Some(account) = get_active_account(&self.state).cloned() else { return; };
        if !self.loaders.supports(&mc_version, loader) && self.loaders.loaded {
            self.show_toast(format!("{} is not available for {}.", loader.label(), mc_version), true);
            return;
        }

        let already_installed_id = self.find_installed_loader_version(&mc_version, loader);
        self.user_stopped_game = false;
        self.crash_report = None;
        self.last_launch_req = Some(PendingLaunch {
            mc_version: mc_version.clone(),
            loader,
            profile_id: profile_id.clone(),
            custom_instance_dir: custom_instance_dir.clone(),
        });
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let client = self.http.clone();
        let base_dir = PathBuf::from(&self.state.settings.game_dir);
        let inst_dir = custom_instance_dir.unwrap_or_else(|| base_dir.clone());
        self.last_launch_instance_dir = Some(inst_dir.clone());
        let mut settings = self.state.settings.clone();
        settings.in_game_theme = chosen_theme;
        let avail = self.loaders.clone();
        let running_child = self.running_child.clone();
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();

        self.rt.spawn(async move {
            let active_acc = match ensure_fresh_account(&client, &account).await {
                Ok(acc) => {
                    if acc.account_type == AccountType::Microsoft {
                        let _ = tx.send(BgEvent::AccountRefreshed(acc.clone()));
                    }
                    acc
                }
                Err(e) => {
                    let _ = tx.send(BgEvent::LaunchError(e));
                    ctx_c.request_repaint();
                    return;
                }
            };

            let tx_p = tx.clone();
            let ctx_p = ctx_c.clone();
            let progress_cb = Arc::new(move |p: DownloadProgress| {
                let _ = tx_p.send(BgEvent::Progress(Some(p)));
                ctx_p.request_repaint();
            });

            let resolved_id = if let Some(existing) = already_installed_id {
                if loader == ModLoader::ForgeOptiFine {
                    match install_with_loader(&client, &base_dir, &inst_dir, &mc_version, loader, &avail, &settings, cancel.clone(), progress_cb.clone()).await {
                        Ok(id) => id,
                        Err(e) => {
                            let _ = tx.send(BgEvent::Progress(None));
                            let _ = tx.send(BgEvent::LaunchError(e));
                            ctx_c.request_repaint();
                            return;
                        }
                    }
                } else {
                    existing
                }
            } else {
                match install_with_loader(&client, &base_dir, &inst_dir, &mc_version, loader, &avail, &settings, cancel.clone(), progress_cb.clone()).await {
                    Ok(id) => id,
                    Err(e) => {
                        let _ = tx.send(BgEvent::Progress(None));
                        let _ = tx.send(BgEvent::LaunchError(e));
                        ctx_c.request_repaint();
                        return;
                    }
                }
            };

            let tx_log = tx.clone();
            let ctx_log = ctx_c.clone();
            let on_log = Arc::new(move |entry: LogEntry| {
                let _ = tx_log.send(BgEvent::Log(entry));
                ctx_log.request_repaint();
            });

            let tx_exit = tx.clone();
            let ctx_exit = ctx_c.clone();
            let on_exit = Arc::new(move |code: i32| {
                // Restore Win32 window directly from background thread so eframe wakes up
                // immediately even when hidden (works on normal Quit, Alt+F4, kill, or crash)!
                win_window::restore_launcher();
                let _ = tx_exit.send(BgEvent::GameExited(code));
                ctx_exit.request_repaint();
            });

            let res = launch_game(&client, &base_dir, &inst_dir, &resolved_id, &active_acc, &settings, cancel, running_child, progress_cb, on_log, on_exit).await;
            let _ = tx.send(BgEvent::Progress(None));
            match res {
                Ok(()) => { let _ = tx.send(BgEvent::LaunchStarted { profile_id, resolved_id }); }
                Err(e) => { let _ = tx.send(BgEvent::LaunchError(e)); }
            }
            ctx_c.request_repaint();
        });
    }

    fn stop_running_game(&mut self) {
        let mut killed = false;
        if let Ok(mut guard) = self.running_child.lock() {
            if let Some(child) = guard.as_mut() {
                self.user_stopped_game = true;
                let _ = child.kill();
                killed = true;
            }
        }
        if killed {
            self.show_toast("Stopping Minecraft...", false);
        }
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::CatalogLoaded(cat) => {
                    self.refreshing_catalog = false;
                    if self.state.settings.selected_version.is_none() {
                        let pick = cat.latest_release.clone().or_else(|| cat.versions.first().map(|v| v.id.clone()));
                        if let Some(id) = pick {
                            self.state.settings.selected_version = Some(id);
                            save_state(&self.state);
                        }
                    }
                    self.catalog = cat;
                }
                BgEvent::LoadersLoaded(avail) => self.loaders = avail,
                BgEvent::Progress(p) => self.download_progress = p,
                BgEvent::InstallDone { profile_id, result } => match result {
                    Ok(vid) => {
                        if let Some(pid) = profile_id {
                            if let Some(prof) = self.state.installations.iter_mut().find(|p| p.id == pid) {
                                prof.resolved_version_id = Some(vid.clone());
                                save_state(&self.state);
                            }
                        }
                        self.show_toast(format!("{} ready!", vid), false);
                        self.trigger_catalog_refresh(ctx);
                    }
                    Err(e) => self.show_toast(e, true),
                },
                BgEvent::LaunchStarted { profile_id, resolved_id } => {
                    if let Some(pid) = profile_id {
                        if let Some(prof) = self.state.installations.iter_mut().find(|p| p.id == pid) {
                            prof.resolved_version_id = Some(resolved_id.clone());
                            save_state(&self.state);
                        }
                    }
                    self.running_version = Some(resolved_id.clone());
                    self.show_toast(format!("Launched {}", resolved_id), false);
                    self.trigger_catalog_refresh(ctx);
                    // Auto-hide launcher cleanly via Win32 ShowWindow while Minecraft runs!
                    if self.state.settings.auto_hide_on_launch {
                        win_window::hide_launcher();
                    }
                }
                BgEvent::LaunchError(e) => {
                    win_window::restore_launcher();
                    self.logs.push(make_log(LogLevel::Error, &e));
                    self.show_toast(e, true);
                }
                BgEvent::GameExited(code) => {
                    let exited_ver = self.running_version.take().unwrap_or_else(|| "Minecraft".to_string());
                    win_window::restore_launcher();
                    ctx.send_viewport_cmd(ViewportCommand::Focus);

                    if code != 0 && !self.user_stopped_game {
                        let inst_dir = self
                            .last_launch_instance_dir
                            .clone()
                            .unwrap_or_else(|| PathBuf::from(&self.state.settings.game_dir));
                        self.crash_report = Some(build_crash_report(
                            &exited_ver,
                            code,
                            &inst_dir,
                            &self.logs,
                            self.state.settings.language,
                        ));
                    }
                    self.user_stopped_game = false;
                }
                BgEvent::Log(entry) => {
                    if self.logs.len() > 2000 { self.logs.drain(0..400); }
                    self.logs.push(entry);
                }
                BgEvent::MsLoginResult(res) => {
                    self.ms_busy = false;
                    match res {
                        Ok(acc) => {
                            let name = acc.username.clone();
                            upsert_account(&mut self.state, acc, true);
                            self.ms_modal_open = false;
                            self.ms_url_input.clear();
                            self.ms_error = None;
                            self.show_toast(format!("Signed in: {}", name), false);
                        }
                        Err(e) => self.ms_error = Some(e),
                    }
                }
                BgEvent::AccountRefreshed(acc) => {
                    let keep_active = self.state.active_account_id.as_deref() == Some(&acc.id);
                    upsert_account(&mut self.state, acc, keep_active);
                }
                BgEvent::JavasDetected(list) => self.detected_javas = list,
                BgEvent::ModsSearchLoaded(res) => {
                    self.mods_searching = false;
                    match res {
                        Ok(items) => {
                            for item in &items {
                                if let Some(ref url) = item.icon_url {
                                    if !self.mod_icon_textures.contains_key(&item.project_id)
                                        && self.mod_icon_requested.insert(item.project_id.clone())
                                    {
                                        let client = self.http.clone();
                                        let tx = self.tx.clone();
                                        let ctx_c = ctx.clone();
                                        let pid = item.project_id.clone();
                                        let url_s = url.clone();
                                        self.rt.spawn(async move {
                                            if let Some(img) = fetch_mod_icon(&client, &url_s).await {
                                                let _ = tx.send(BgEvent::ModIconLoaded { project_id: pid, img });
                                                ctx_c.request_repaint();
                                            }
                                        });
                                    }
                                }
                                if let Some(ref cover) = item.cover_url {
                                    if !self.mod_cover_textures.contains_key(&item.project_id)
                                        && self.mod_cover_requested.insert(item.project_id.clone())
                                    {
                                        let client = self.http.clone();
                                        let tx = self.tx.clone();
                                        let ctx_c = ctx.clone();
                                        let pid = item.project_id.clone();
                                        let url_s = cover.clone();
                                        self.rt.spawn(async move {
                                            if let Some(img) = fetch_image_resized(&client, &url_s, 360, 160).await {
                                                let _ = tx.send(BgEvent::ModCoverLoaded { project_id: pid, img });
                                                ctx_c.request_repaint();
                                            }
                                        });
                                    }
                                }
                            }
                            self.mods_results = items;
                        }
                        Err(e) => self.show_toast(e, true),
                    }
                }
                BgEvent::ModIconLoaded { project_id, img } => {
                    let (w, h) = img.dimensions();
                    let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
                    let tex = ctx.load_texture(format!("mod_ico_{}", project_id), ci, TextureOptions::LINEAR);
                    self.mod_icon_textures.insert(project_id, tex);
                }
                BgEvent::ModCoverLoaded { project_id, img } => {
                    let (w, h) = img.dimensions();
                    let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
                    let tex = ctx.load_texture(format!("mod_cov_{}", project_id), ci, TextureOptions::LINEAR);
                    self.mod_cover_textures.insert(project_id, tex);
                }
                BgEvent::ModDetailLoaded(res) => {
                    self.mod_detail_loading = false;
                    match res {
                        Ok(detail) => {
                            let first_urls: Vec<String> = detail.gallery_urls.iter().take(4).cloned().collect();
                            self.mod_detail_data = Some(detail);
                            for u in first_urls {
                                self.request_gallery_image(&u, ctx);
                            }
                        }
                        Err(e) => self.show_toast(e, true),
                    }
                }
                BgEvent::ModGalleryImageLoaded { url, img } => {
                    let (w, h) = img.dimensions();
                    let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
                    let tex = ctx.load_texture(format!("mod_gal_{}", url), ci, TextureOptions::LINEAR);
                    self.mod_gallery_textures.insert(url, tex);
                }
                BgEvent::ModInstallDone(res) => {
                    self.mods_busy_id = None;
                    match res {
                        Ok(fname) => {
                            self.refresh_installed_mods();
                            self.show_toast(format!("Installed: {}", fname), false);
                        }
                        Err(e) => self.show_toast(e, true),
                    }
                }
                BgEvent::ModpackInstallDone(res) => {
                    self.mods_busy_id = None;
                    match res {
                        Ok(prof) => {
                            let name = prof.name.clone();
                            self.state.settings.selected_profile_id = Some(prof.id.clone());
                            self.state.settings.selected_version = Some(prof.mc_version.clone());
                            self.state.settings.selected_loader = Some(prof.loader);
                            self.state.installations.insert(0, prof);
                            save_state(&self.state);
                            self.refresh_installed_mods();
                            self.show_toast(format!("Modpack '{}' ready!", name), false);
                        }
                        Err(e) => self.show_toast(e, true),
                    }
                }
                BgEvent::SkinUrlLoaded(res) => match res {
                    Ok((_path, img)) => self.skin_editor.set_loaded_image(img),
                    Err(e) => {
                        self.skin_editor.busy_url = false;
                        self.skin_editor.error = Some(e);
                    }
                },
            }
        }
    }
}

impl eframe::App for VynxClientApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);

        // Smooth lightweight ambient animation tick (~30 FPS on Play / Welcome / Downloading)
        if self.state.accounts.is_empty() || self.tab == Tab::Play || self.download_progress.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        // Smooth 3D mouse-tracking parallax offset [-1.0..1.0] for Home Hero & Welcome screen!
        let screen_r = ctx.screen_rect();
        if let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) {
            let nx = (((pos.x - screen_r.center().x) / (screen_r.width() * 0.5).max(1.0))).clamp(-1.0, 1.0);
            let ny = (((pos.y - screen_r.center().y) / (screen_r.height() * 0.5).max(1.0))).clamp(-1.0, 1.0);
            self.parallax_x += (nx - self.parallax_x) * 0.10;
            self.parallax_y += (ny - self.parallax_y) * 0.10;
        } else {
            self.parallax_x *= 0.94;
            self.parallax_y *= 0.94;
        }

        if let Some((_, _, at)) = self.toast {
            if at.elapsed().as_secs_f32() > 4.5 {
                self.toast = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }

        if self.state.accounts.is_empty() {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(pal().bg_deep).inner_margin(Margin::ZERO))
                .show(ctx, |ui| {
                    self.render_welcome_signin_screen(ui, ctx);
                });
            self.render_ms_modal(ctx);
            self.render_toast(ctx);
            return;
        }

        // Clean single 1px divider seam between Sidebar and CentralPanel (no double-stroke gap!)
        egui::SidePanel::left("vynx_sidebar")
            .exact_width(220.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(pal().bg_sidebar).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                self.render_sidebar(ui, ctx);
                let sr = ui.max_rect();
                ui.painter().line_segment(
                    [Pos2::new(sr.right() - 0.5, sr.top()), Pos2::new(sr.right() - 0.5, sr.bottom())],
                    Stroke::new(1.0_f32, pal().border_line),
                );
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal().bg_deep).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                self.render_frameless_titlebar(ui, ctx);

                match self.tab {
                    Tab::Play => self.render_play_tab(ui, ctx),
                    Tab::Installations => self.render_installations_tab(ui, ctx),
                    Tab::Mods => self.render_mods_tab(ui, ctx),
                    Tab::Accounts => self.render_accounts_tab(ui),
                    Tab::Logs => self.render_logs_tab(ui),
                    Tab::Settings => self.render_settings_tab(ui, ctx),
                }
            });

        match self.skin_editor.render(ctx) {
            SkinEditorAction::None => {}
            SkinEditorAction::Saved { account_id, skin_path, skin_slim } => {
                if let Some(acc) = self.state.accounts.iter_mut().find(|a| a.id == account_id) {
                    acc.skin_path = Some(skin_path.clone());
                    acc.skin_slim = skin_slim;
                }
                save_state(&self.state);
                self.update_single_head_texture(ctx, &account_id, Some(&skin_path));
                self.show_toast("Skin saved!", false);
            }
            SkinEditorAction::Cleared { account_id } => {
                if let Some(acc) = self.state.accounts.iter_mut().find(|a| a.id == account_id) {
                    acc.skin_path = None;
                }
                save_state(&self.state);
                self.update_single_head_texture(ctx, &account_id, None);
                self.show_toast("Skin cleared.", false);
            }
            SkinEditorAction::DownloadUrl { account_id, url_or_name } => {
                let client = self.http.clone();
                let tx = self.tx.clone();
                let ctx_c = ctx.clone();
                self.rt.spawn(async move {
                    let res = download_skin_from_url_or_name(&client, &account_id, &url_or_name).await;
                    let _ = tx.send(BgEvent::SkinUrlLoaded(res));
                    ctx_c.request_repaint();
                });
            }
        }

        self.render_mod_detail_modal(ctx);
        self.render_crash_handler_modal(ctx);
        self.render_theme_choice_modal(ctx);
        self.render_new_installation_modal(ctx);
        self.render_alt_modal(ctx);
        self.render_ms_modal(ctx);
        self.render_confirm_modals(ctx);
        self.render_toast(ctx);
    }
}

impl VynxClientApp {
    fn render_toast(&self, ctx: &egui::Context) {
        if let Some((ref msg, is_err, _)) = self.toast {
            egui::Area::new(egui::Id::new("vynx_toast"))
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-18.0, -18.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(pal().bg_panel)
                        .stroke(Stroke::new(1.5_f32, if is_err { ERR_RED } else { VYNX_GREEN }))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(if is_err { ERR_RED } else { pal().text_main }).size(12.5).strong());
                        });
                });
        }
    }

    // ========================================================================
    // Falcon-Style Split-Screen Welcome Screen (Animated + VI/EN!)
    // ========================================================================
    fn render_welcome_signin_screen(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let time = ctx.input(|i| i.time);
        let full = ui.max_rect();
        let left_w = (full.width() * 0.44).clamp(320.0, 480.0);
        let left_rect = Rect::from_min_max(full.min, Pos2::new(full.left() + left_w, full.bottom()));
        let right_rect = Rect::from_min_max(Pos2::new(left_rect.right(), full.top()), full.max);

        let p = ui.painter();
        let cp = p.with_clip_rect(left_rect);
        cp.rect_filled(left_rect, CornerRadius::ZERO, pal().bg_hero_sky);

        // Rich atmospheric sky glow + 3D mouse-parallax layers!
        let px = self.parallax_x;
        let py = self.parallax_y;
        let lw = left_rect.width();
        let lh = left_rect.height();

        // Moon / emerald sun halo drifting gently with mouse (0.5x parallax)
        let orb_c = Pos2::new(left_rect.left() + lw * 0.78 - px * 10.0, left_rect.top() + lh * 0.24 - py * 7.0);
        let breathe = ((time * 1.4).sin() * 3.0) as f32;
        cp.rect_filled(Rect::from_center_size(orb_c, Vec2::splat(94.0 + breathe * 1.5)), CornerRadius::ZERO, pal().hero_sun_glow.linear_multiply(0.55));
        cp.rect_filled(Rect::from_center_size(orb_c, Vec2::splat(64.0 + breathe * 0.8)), CornerRadius::ZERO, pal().hero_sun_glow);
        cp.rect_filled(Rect::from_center_size(orb_c, Vec2::splat(40.0)), CornerRadius::ZERO, VYNX_GREEN);
        cp.rect_filled(Rect::from_min_size(orb_c - Vec2::splat(20.0), Vec2::new(40.0, 3.0)), CornerRadius::ZERO, VYNX_GREEN_TOP);

        // Soft drifting voxel clouds (0.75x parallax)
        for &(cx, cy, cw_c, ch_c, spd) in &[
            (0.22, 0.20, 74.0_f32, 14.0_f32, 0.012),
            (0.64, 0.34, 92.0_f32, 16.0_f32, 0.008),
            (0.36, 0.42, 58.0_f32, 12.0_f32, 0.015),
        ] {
            let drift = ((cx + time * spd) % 1.25 - 0.12) as f32;
            let cpos = Pos2::new(left_rect.left() + lw * drift - px * 14.0, left_rect.top() + lh * cy - py * 8.0);
            cp.rect_filled(Rect::from_center_size(cpos, Vec2::new(cw_c, ch_c)), CornerRadius::ZERO, Color32::from_rgba_unmultiplied(150, 214, 130, 28));
            cp.rect_filled(Rect::from_center_size(cpos - Vec2::new(0.0, ch_c * 0.5), Vec2::new(cw_c * 0.62, ch_c * 0.6)), CornerRadius::ZERO, Color32::from_rgba_unmultiplied(170, 230, 150, 24));
        }

        // Twinkling stars (0.4x parallax)
        for (idx, (sx, sy, sz)) in [
            (0.18, 0.28, 4.0_f32),
            (0.32, 0.22, 5.0_f32),
            (0.54, 0.14, 4.5_f32),
            (0.70, 0.28, 5.5_f32),
            (0.84, 0.44, 5.5_f32),
            (0.91, 0.11, 5.0_f32),
            (0.45, 0.35, 3.5_f32),
        ]
        .iter()
        .enumerate()
        {
            let pulse = (0.4 + 0.6 * ((time * 1.8 + idx as f64 * 1.3).sin() * 0.5 + 0.5)) as f32;
            let pos = Pos2::new(left_rect.left() + lw * sx - px * 7.0, left_rect.top() + lh * sy - py * 5.0);
            cp.rect_filled(
                Rect::from_center_size(pos, Vec2::splat(*sz)),
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(156, 224, 136, (235.0 * pulse) as u8),
            );
        }

        // Layered 3D-parallax stepped voxel hills (far 1.0x, mid 1.7x, foreground trees 2.4x!)
        let cols_far = [0.24, 0.36, 0.46, 0.56, 0.54, 0.42, 0.36, 0.46, 0.38];
        let cw = (lw + 60.0) / cols_far.len() as f32;
        for (i, &r) in cols_far.iter().enumerate() {
            let x0 = left_rect.left() - 30.0 + i as f32 * cw - px * 16.0;
            let x1 = x0 + cw + 0.8;
            let y0 = left_rect.bottom() - lh * r - py * 9.0;
            cp.rect_filled(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, left_rect.bottom() + 20.0)), CornerRadius::ZERO, pal().hero_hill_far);
            cp.rect_filled(Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(x1 - x0, 4.5)), CornerRadius::ZERO, pal().hero_hill_far_top);
        }
        let cols_mid = [0.16, 0.25, 0.34, 0.42, 0.31, 0.23, 0.28, 0.35, 0.24];
        for (i, &r) in cols_mid.iter().enumerate() {
            let x0 = left_rect.left() - 36.0 + i as f32 * cw - px * 28.0;
            let x1 = x0 + cw + 0.8;
            let y0 = left_rect.bottom() - lh * r - py * 14.0;
            cp.rect_filled(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, left_rect.bottom() + 20.0)), CornerRadius::ZERO, pal().hero_hill_mid);
            cp.rect_filled(Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(x1 - x0, 4.0)), CornerRadius::ZERO, pal().hero_hill_mid_top);
        }
        // Foreground voxel pine silhouettes + glowing emerald fireflies (2.4x parallax!)
        for &(tx, ty, sc) in &[(0.18, 0.22, 1.15_f32), (0.76, 0.24, 1.05_f32), (0.50, 0.14, 0.95_f32)] {
            let u = 13.0 * sc;
            let cx = left_rect.left() + lw * tx - px * 38.0;
            let by = left_rect.bottom() - lh * ty - py * 18.0;
            let tc = pal().hero_hill_near;
            cp.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 0.45, by - u * 2.5), Pos2::new(cx + u * 0.45, left_rect.bottom() + 10.0)), CornerRadius::ZERO, tc);
            cp.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 1.45, by - u * 4.5), Pos2::new(cx + u * 1.45, by - u * 2.1)), CornerRadius::ZERO, tc);
            cp.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 0.85, by - u * 5.7), Pos2::new(cx + u * 0.85, by - u * 4.3)), CornerRadius::ZERO, tc);
        }
        for i in 0..8 {
            let fi = i as f64;
            let fx = ((0.12 + 0.11 * fi + (time * 0.25 + fi).sin() * 0.04) as f32).clamp(0.05, 0.95);
            let fy = ((0.58 + 0.04 * fi + (time * 0.7 + fi * 1.7).cos() * 0.05) as f32).clamp(0.3, 0.92);
            let glow = (0.35 + 0.65 * ((time * 2.2 + fi * 1.4).sin() * 0.5 + 0.5)) as f32;
            let fp = Pos2::new(left_rect.left() + lw * fx - px * 34.0, left_rect.top() + lh * fy - py * 16.0);
            cp.rect_filled(Rect::from_center_size(fp, Vec2::splat(4.5)), CornerRadius::ZERO, Color32::from_rgba_unmultiplied(150, 238, 120, (210.0 * glow) as u8));
        }

        let left_drag = Rect::from_min_size(left_rect.min, Vec2::new(left_rect.width(), 80.0));
        if ui.interact(left_drag, ui.id().with("w_ldrag"), Sense::drag()).drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let mark_r = Rect::from_min_size(left_rect.min + Vec2::new(30.0, 28.0), Vec2::splat(40.0));
        self.draw_brand_logo(p, mark_r);
        draw_geometric_vynx_wordmark(p, left_rect.min + Vec2::new(82.0, 32.0), 22.0);
        p.text(
            left_rect.min + Vec2::new(83.0, 56.0),
            Align2::LEFT_TOP,
            "C L I E N T",
            FontId::new(10.0, FontFamily::Name("bold".into())),
            pal().accent_text,
        );
        p.line_segment([left_rect.right_top(), left_rect.right_bottom()], Stroke::new(1.0_f32, pal().border_line));

        // RIGHT HALF
        p.rect_filled(right_rect, CornerRadius::ZERO, pal().bg_deep);

        // Top-right VI/EN toggle + — and ×
        let btn_w = 42.0;
        let close_r = Rect::from_min_size(Pos2::new(right_rect.right() - btn_w, right_rect.top()), Vec2::new(btn_w, 38.0));
        let min_r = Rect::from_min_size(Pos2::new(close_r.left() - btn_w, right_rect.top()), Vec2::new(btn_w, 38.0));
        let lang_r = Rect::from_min_size(Pos2::new(min_r.left() - 62.0, right_rect.top() + 7.0), Vec2::new(54.0, 24.0));
        let rdrag = Rect::from_min_max(right_rect.min, Pos2::new(lang_r.left() - 6.0, right_rect.top() + 38.0));
        if ui.interact(rdrag, ui.id().with("w_rdrag"), Sense::drag()).drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let lr = ui.interact(lang_r, ui.id().with("w_lang"), Sense::click());
        p.rect_filled(lang_r, CornerRadius::ZERO, if lr.hovered() { pal().bg_hover } else { pal().bg_panel });
        p.rect_stroke(lang_r, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);
        p.text(
            lang_r.center(),
            Align2::CENTER_CENTER,
            self.state.settings.language.badge(),
            FontId::new(11.5, FontFamily::Name("bold".into())),
            pal().accent_text,
        );
        if lr.clicked() {
            self.state.settings.language = self.state.settings.language.next();
            save_state(&self.state);
        }

        let mr = ui.interact(min_r, ui.id().with("w_min"), Sense::click());
        if mr.hovered() { p.rect_filled(min_r, CornerRadius::ZERO, pal().bg_card); }
        p.line_segment([min_r.center() + Vec2::new(-5.0, 1.0), min_r.center() + Vec2::new(5.0, 1.0)], Stroke::new(1.5_f32, pal().text_sub));
        if mr.clicked() { ctx.send_viewport_cmd(ViewportCommand::Minimized(true)); }

        let cr = ui.interact(close_r, ui.id().with("w_cls"), Sense::click());
        if cr.hovered() { p.rect_filled(close_r, CornerRadius::ZERO, ERR_BTN); }
        let cc = close_r.center();
        let xc = if cr.hovered() { Color32::WHITE } else { pal().text_sub };
        p.line_segment([cc + Vec2::new(-4.5, -4.5), cc + Vec2::new(4.5, 4.5)], Stroke::new(1.4_f32, xc));
        p.line_segment([cc + Vec2::new(4.5, -4.5), cc + Vec2::new(-4.5, 4.5)], Stroke::new(1.4_f32, xc));
        if cr.clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }

        let center_box = Rect::from_center_size(right_rect.center(), Vec2::new(360.0, 410.0));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(center_box), |ui| {
            ui.vertical_centered(|ui| {
                // Gently-floating crisp Vynx brand logo emblem
                let float_y = ((time * 2.0).sin() * 2.5) as f32;
                let big_v = ui.allocate_space(Vec2::splat(72.0)).1.translate(Vec2::new(0.0, float_y));
                self.draw_brand_logo(ui.painter(), big_v);

                ui.add_space(16.0);
                ui.label(RichText::new(s.sign_in).font(FontId::new(28.0, FontFamily::Name("bold".into()))).color(pal().text_main));
                ui.add_space(6.0);
                ui.label(RichText::new(s.welcome_sub).size(13.0).color(pal().text_sub));
                ui.add_space(22.0);

                // Crisp White Microsoft Button
                let ms_rect = ui.allocate_space(Vec2::new(330.0, 48.0)).1;
                let ms_resp = ui.interact(ms_rect, ui.id().with("w_ms_btn"), Sense::click());
                let hover_t = ctx.animate_bool_with_time(ui.id().with("w_ms_h"), ms_resp.hovered(), 0.12);
                let ms_bg = lerp_color(Color32::from_rgb(245, 250, 244), Color32::from_rgb(220, 242, 214), hover_t);
                ui.painter().rect_filled(ms_rect, CornerRadius::ZERO, ms_bg);
                ui.painter().rect_filled(Rect::from_min_max(Pos2::new(ms_rect.left(), ms_rect.bottom() - 4.0), ms_rect.max), CornerRadius::ZERO, Color32::from_rgb(176, 198, 170));
                ui.painter().text(
                    ms_rect.center() - Vec2::new(0.0, 1.5),
                    Align2::CENTER_CENTER,
                    s.sign_in_ms,
                    FontId::new(14.5, FontFamily::Name("bold".into())),
                    Color32::from_rgb(12, 22, 10),
                );
                if ms_resp.clicked() {
                    self.ms_modal_open = true;
                    self.ms_error = None;
                }

                ui.add_space(12.0);

                if !self.welcome_offline_open {
                    let alt_rect = ui.allocate_space(Vec2::new(330.0, 46.0)).1;
                    if draw_vynx_play_button(ui, "w_alt_btn", alt_rect, s.offline_alt_btn, false, true) {
                        self.welcome_offline_open = true;
                        self.welcome_alt_error = None;
                    }
                } else {
                    Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, VYNX_GREEN)).inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_width(306.0);
                        ui.label(RichText::new(s.offline_username_lbl).size(11.0).strong().color(pal().accent_text));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(&mut self.welcome_alt_input).hint_text("3-16 chars...").desired_width(210.0));
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                self.submit_welcome_alt();
                            }
                            if boxy_small_button(ui, "Rand", false).clicked() {
                                self.welcome_alt_input = random_alt_name();
                            }
                        });
                        if let Some(ref err) = self.welcome_alt_error {
                            ui.add_space(4.0);
                            ui.label(RichText::new(err).color(ERR_RED).size(11.5));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if boxy_small_button(ui, s.enter_vynx, true).clicked() { self.submit_welcome_alt(); }
                            if boxy_small_button(ui, s.back, false).clicked() { self.welcome_offline_open = false; }
                        });
                    });
                }

                ui.add_space(20.0);
                ui.label(RichText::new(s.welcome_footer).size(12.0).color(pal().text_muted));
            });
        });
    }

    fn submit_welcome_alt(&mut self) {
        match build_offline_account(&self.welcome_alt_input) {
            Ok(acc) => {
                let name = acc.username.clone();
                upsert_account(&mut self.state, acc, true);
                self.welcome_offline_open = false;
                self.welcome_alt_input.clear();
                self.welcome_alt_error = None;
                self.show_toast(format!("Welcome, {}!", name), false);
            }
            Err(e) => self.welcome_alt_error = Some(e),
        }
    }
}

// ============================================================================
// Shell: Frameless Titlebar (with VI/EN Switch) + Animated Sidebar
// ============================================================================

impl VynxClientApp {
    fn render_frameless_titlebar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let bar_h = 38.0;
        let rect = ui.allocate_space(Vec2::new(ui.available_width(), bar_h)).1;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, pal().bg_deep);

        let btn_w = 42.0;
        let close_rect = Rect::from_min_size(Pos2::new(rect.right() - btn_w, rect.top()), Vec2::new(btn_w, bar_h));
        let max_rect = Rect::from_min_size(Pos2::new(close_rect.left() - btn_w, rect.top()), Vec2::new(btn_w, bar_h));
        let min_rect = Rect::from_min_size(Pos2::new(max_rect.left() - btn_w, rect.top()), Vec2::new(btn_w, bar_h));
        let lang_rect = Rect::from_min_size(Pos2::new(min_rect.left() - 62.0, rect.top() + 7.0), Vec2::new(54.0, 24.0));

        let drag_rect = Rect::from_min_max(rect.min, Pos2::new(lang_rect.left() - 6.0, rect.bottom()));
        let drag_resp = ui.interact(drag_rect, ui.id().with("titlebar_drag"), Sense::click_and_drag());
        if drag_resp.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag_resp.double_clicked() {
            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
        }

        if let Some(ref rv) = self.running_version {
            let dot_pos = Pos2::new(drag_rect.left() + 22.0, drag_rect.center().y);
            ui.painter().rect_filled(Rect::from_center_size(dot_pos, Vec2::splat(7.0)), CornerRadius::ZERO, VYNX_GREEN);
            ui.painter().text(dot_pos + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, format!("PLAYING {}", rv), FontId::new(11.5, FontFamily::Name("bold".into())), pal().accent_text);
        } else if self.catalog.offline {
            ui.painter().text(Pos2::new(drag_rect.left() + 22.0, drag_rect.center().y), Align2::LEFT_CENTER, "OFFLINE", FontId::new(11.5, FontFamily::Name("bold".into())), WARN_AMBER);
        }

        // Quick Language Switcher (EN / VI / 中文)
        let lr = ui.interact(lang_rect, ui.id().with("tb_lang"), Sense::click());
        ui.painter().rect_filled(lang_rect, CornerRadius::ZERO, if lr.hovered() { pal().bg_hover } else { pal().bg_panel });
        ui.painter().rect_stroke(lang_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, if lr.hovered() { VYNX_GREEN } else { pal().border_line }), StrokeKind::Inside);
        ui.painter().text(
            lang_rect.center(),
            Align2::CENTER_CENTER,
            self.state.settings.language.badge(),
            FontId::new(11.5, FontFamily::Name("bold".into())),
            pal().accent_text,
        );
        if lr.clicked() {
            self.state.settings.language = self.state.settings.language.next();
            save_state(&self.state);
        }

        let min_r = ui.interact(min_rect, ui.id().with("win_min"), Sense::click());
        if min_r.hovered() { ui.painter().rect_filled(min_rect, CornerRadius::ZERO, pal().bg_card); }
        ui.painter().line_segment([Pos2::new(min_rect.center().x - 5.0, min_rect.center().y + 1.0), Pos2::new(min_rect.center().x + 5.0, min_rect.center().y + 1.0)], Stroke::new(1.4_f32, pal().text_sub));
        if min_r.clicked() { ctx.send_viewport_cmd(ViewportCommand::Minimized(true)); }

        let max_r = ui.interact(max_rect, ui.id().with("win_max"), Sense::click());
        if max_r.hovered() { ui.painter().rect_filled(max_rect, CornerRadius::ZERO, pal().bg_card); }
        ui.painter().rect_stroke(Rect::from_center_size(max_rect.center(), Vec2::splat(9.0)), CornerRadius::ZERO, Stroke::new(1.3_f32, pal().text_sub), StrokeKind::Inside);
        if max_r.clicked() {
            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
        }

        let close_r = ui.interact(close_rect, ui.id().with("win_close"), Sense::click());
        if close_r.hovered() { ui.painter().rect_filled(close_rect, CornerRadius::ZERO, ERR_BTN); }
        let c = close_rect.center();
        let x_col = if close_r.hovered() { Color32::WHITE } else { pal().text_sub };
        ui.painter().line_segment([c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)], Stroke::new(1.4_f32, x_col));
        ui.painter().line_segment([c + Vec2::new(4.5, -4.5), c + Vec2::new(-4.5, 4.5)], Stroke::new(1.4_f32, x_col));
        if close_r.clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }
    }

    fn render_sidebar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let brand_rect = ui.allocate_space(Vec2::new(ui.available_width(), 74.0)).1;
        let drag_r = ui.interact(brand_rect, ui.id().with("brand_drag"), Sense::drag());
        if drag_r.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let mark_rect = Rect::from_min_size(brand_rect.min + Vec2::new(18.0, 18.0), Vec2::splat(38.0));
        self.draw_brand_logo(ui.painter(), mark_rect);

        // Matching signature geometric VYNX wordmark + evenly spaced CLIENT subtitle!
        draw_geometric_vynx_wordmark(ui.painter(), brand_rect.min + Vec2::new(64.0, 20.0), 18.0);
        ui.painter().text(
            brand_rect.min + Vec2::new(65.0, 42.0),
            Align2::LEFT_TOP,
            "C L I E N T",
            FontId::new(10.0, FontFamily::Name("bold".into())),
            pal().accent_text,
        );

        ui.add_space(10.0);

        let installed_count = self.catalog.versions.iter().filter(|v| v.installed).count() + self.state.installations.len();
        let mods_count = self.installed_mods.len();
        let acc_count = self.state.accounts.len();

        // Record the EXACT active row rect so the sliding green bar NEVER drifts off-center!
        let mut active_row_rect: Option<Rect> = None;

        let (clicked_play, r_play) = sidebar_nav_row(ui, s.nav_play, None, self.tab == Tab::Play, NavIcon::Play);
        if self.tab == Tab::Play { active_row_rect = Some(r_play); }
        if clicked_play { self.tab = Tab::Play; }

        let (clicked_inst, r_inst) = sidebar_nav_row(ui, s.nav_installations, if installed_count > 0 { Some(format!("{}", installed_count)) } else { None }, self.tab == Tab::Installations, NavIcon::Blocks);
        if self.tab == Tab::Installations { active_row_rect = Some(r_inst); }
        if clicked_inst { self.tab = Tab::Installations; }

        let (clicked_mods, r_mods) = sidebar_nav_row(ui, s.nav_mods, if mods_count > 0 { Some(format!("{}", mods_count)) } else { None }, self.tab == Tab::Mods, NavIcon::Mods);
        if self.tab == Tab::Mods { active_row_rect = Some(r_mods); }
        if clicked_mods {
            self.tab = Tab::Mods;
            self.refresh_installed_mods();
            if self.mods_results.is_empty() && !self.mods_searching {
                self.trigger_mods_search(ctx);
            }
        }

        let (clicked_acc, r_acc) = sidebar_nav_row(ui, s.nav_accounts, if acc_count > 0 { Some(format!("{}", acc_count)) } else { None }, self.tab == Tab::Accounts, NavIcon::Users);
        if self.tab == Tab::Accounts { active_row_rect = Some(r_acc); }
        if clicked_acc { self.tab = Tab::Accounts; }

        let (clicked_logs, r_logs) = sidebar_nav_row(ui, s.nav_logs, if self.running_version.is_some() { Some("LIVE".to_string()) } else { None }, self.tab == Tab::Logs, NavIcon::Logs);
        if self.tab == Tab::Logs { active_row_rect = Some(r_logs); }
        if clicked_logs { self.tab = Tab::Logs; }

        let (clicked_set, r_set) = sidebar_nav_row(ui, s.nav_settings, None, self.tab == Tab::Settings, NavIcon::Settings);
        if self.tab == Tab::Settings { active_row_rect = Some(r_set); }
        if clicked_set { self.tab = Tab::Settings; }

        if let Some(ar) = active_row_rect {
            let animated_bar_y = ctx.animate_value_with_time(egui::Id::new("vynx_nav_bar_y"), ar.top(), 0.14);
            ui.painter().rect_filled(
                Rect::from_min_size(Pos2::new(ar.left(), animated_bar_y), Vec2::new(3.5, ar.height())),
                CornerRadius::ZERO,
                VYNX_GREEN,
            );
        }

        let drawer_h = if self.account_dropdown_open {
            (self.state.accounts.len().min(4) as f32 * 34.0) + 64.0
        } else {
            0.0
        };
        let spacer = (ui.available_height() - 82.0 - drawer_h).max(8.0);
        ui.add_space(spacer);

        if self.account_dropdown_open {
            Frame::new()
                .fill(pal().bg_panel)
                .stroke(Stroke::new(1.0_f32, pal().border_bright))
                .inner_margin(Margin::same(8))
                .outer_margin(Margin::symmetric(12, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let accounts_snap = self.state.accounts.clone();
                    let active_id = self.state.active_account_id.clone();

                    for acc in accounts_snap.iter().take(4) {
                        let is_sel = active_id.as_deref() == Some(acc.id.as_str());
                        let r_rect = ui.allocate_space(Vec2::new(ui.available_width(), 30.0)).1;
                        let r = ui.interact(r_rect, ui.id().with(("sw", &acc.id)), Sense::click());
                        ui.painter().rect_filled(r_rect, CornerRadius::ZERO, if is_sel { pal().bg_active_nav } else if r.hovered() { pal().bg_hover } else { Color32::TRANSPARENT });
                        if is_sel {
                            ui.painter().rect_filled(Rect::from_min_size(r_rect.min, Vec2::new(3.0, r_rect.height())), CornerRadius::ZERO, VYNX_GREEN);
                        }
                        let mini = Rect::from_min_size(r_rect.min + Vec2::new(7.0, 5.0), Vec2::splat(20.0));
                        draw_account_avatar(ui.painter(), mini, Some(acc), self.head_textures.get(&acc.id));
                        ui.painter().text(r_rect.min + Vec2::new(33.0, 7.0), Align2::LEFT_TOP, &acc.username, FontId::proportional(12.0), pal().text_main);
                        let tag = if acc.account_type == AccountType::Microsoft { "MS" } else { "ALT" };
                        ui.painter().text(Pos2::new(r_rect.right() - 6.0, r_rect.center().y), Align2::RIGHT_CENTER, tag, FontId::monospace(9.5), if acc.account_type == AccountType::Microsoft { pal().accent_text } else { WARN_AMBER });
                        if r.clicked() {
                            self.state.active_account_id = Some(acc.id.clone());
                            save_state(&self.state);
                            self.account_dropdown_open = false;
                        }
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if boxy_small_button(ui, "+ Alt", true).clicked() {
                            self.account_dropdown_open = false;
                            self.rename_alt_id = None;
                            self.alt_input.clear();
                            self.alt_error = None;
                            self.add_alt_open = true;
                        }
                        if boxy_small_button(ui, "Microsoft", false).clicked() {
                            self.account_dropdown_open = false;
                            self.ms_modal_open = true;
                            self.ms_error = None;
                        }
                    });
                });
        }

        let active_acc = get_active_account(&self.state).cloned();
        let card_outer = ui.allocate_space(Vec2::new(ui.available_width(), 72.0)).1;
        let card_rect = Rect::from_min_max(card_outer.min + Vec2::new(12.0, 6.0), card_outer.max - Vec2::new(12.0, 14.0));
        let card_r = ui.interact(card_rect, ui.id().with("bottom_acc_card"), Sense::click());

        ui.painter().rect_filled(card_rect, CornerRadius::ZERO, if card_r.hovered() || self.account_dropdown_open { pal().bg_card } else { pal().bg_panel });
        ui.painter().rect_stroke(card_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, if card_r.hovered() || self.account_dropdown_open { VYNX_GREEN } else { pal().border_line }), StrokeKind::Inside);

        let av_rect = Rect::from_min_size(card_rect.min + Vec2::new(9.0, 9.0), Vec2::splat(34.0));
        let tex_opt = active_acc.as_ref().and_then(|a| self.head_textures.get(&a.id));
        draw_account_avatar(ui.painter(), av_rect, active_acc.as_ref(), tex_opt);

        let acc_name = active_acc.as_ref().map(|a| a.username.as_str()).unwrap_or("No Account");
        let acc_sub = match active_acc.as_ref().map(|a| &a.account_type) {
            Some(AccountType::Microsoft) => "Microsoft",
            Some(AccountType::Offline) => "Offline Alt",
            None => "Click to add",
        };

        ui.painter().text(card_rect.min + Vec2::new(51.0, 9.0), Align2::LEFT_TOP, acc_name, FontId::new(13.0, FontFamily::Name("bold".into())), pal().text_main);
        ui.painter().text(card_rect.min + Vec2::new(51.0, 27.0), Align2::LEFT_TOP, acc_sub, FontId::proportional(11.0), if active_acc.as_ref().map(|a| a.account_type == AccountType::Offline).unwrap_or(false) { WARN_AMBER } else { pal().text_muted });

        if card_r.clicked() {
            self.account_dropdown_open = !self.account_dropdown_open;
        }
    }
}

// ============================================================================
// Play Tab (Animated Hero + Smooth Animated Progress Bar + Segoe UI)
// ============================================================================

impl VynxClientApp {
    fn render_play_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let lang = self.state.settings.language;
        let time = ctx.input(|i| i.time);
        let (mc_ver_opt, active_loader, active_prof_id, active_custom_dir) = self.active_mc_version_and_loader();
        let active_prof = self.active_profile().cloned();
        let active_acc = get_active_account(&self.state).cloned();
        let is_running = self.running_version.is_some();
        let is_downloading = self.download_progress.is_some();

        let is_installed = mc_ver_opt
            .as_deref()
            .and_then(|v| self.find_installed_loader_version(v, active_loader))
            .is_some();

        // NO outer scroll on Play tab! The Hero expands seamlessly as tall as the window!
        Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
            let avail_w = ui.available_width();
            let avail_h = ui.available_height();
            // Reserve exact bottom height for Edition bar + Launch bar + compact Info Strip
            let bottom_reserve = if mc_ver_opt.is_some() { 196.0 } else { 150.0 };
            let hero_h = (avail_h - bottom_reserve).max(240.0);
            let hero_rect = ui.allocate_space(Vec2::new(avail_w, hero_h)).1;

            let badge_label = if let Some(ref prof) = active_prof {
                format!("{}  •  {} ({})", prof.name, prof.mc_version, prof.loader.label())
            } else if let Some(ref ver) = mc_ver_opt {
                format!("{}  •  {}", ver, active_loader.label())
            } else {
                s.loading_versions.to_string()
            };
            let ver_str = mc_ver_opt.as_deref().unwrap_or("");
            draw_vynx_version_hero(
                ui.painter(),
                hero_rect,
                ver_str,
                &badge_label,
                s.hero_sub,
                is_running,
                is_installed,
                time,
                self.parallax_x,
                self.parallax_y,
            );

            // Right-side VYNX CLIENT NEWS & UPDATES overlay panel inside the Hero!
            if hero_rect.width() >= 620.0 {
                let news_w = (hero_rect.width() * 0.34).clamp(250.0, 320.0);
                let news_rect = Rect::from_min_max(
                    Pos2::new(hero_rect.right() - news_w - 16.0, hero_rect.top() + 16.0),
                    Pos2::new(hero_rect.right() - 16.0, hero_rect.bottom() - 16.0),
                );
                let bg_glass = if pal().is_light {
                    Color32::from_rgba_unmultiplied(248, 252, 246, 224)
                } else {
                    Color32::from_rgba_unmultiplied(9, 16, 8, 212)
                };
                ui.painter().rect_filled(news_rect, CornerRadius::ZERO, bg_glass);
                ui.painter().rect_stroke(news_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_bright), StrokeKind::Inside);
                ui.painter().rect_filled(Rect::from_min_size(news_rect.min, Vec2::new(news_rect.width(), 2.5)), CornerRadius::ZERO, VYNX_GREEN);

                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(news_rect.shrink(12.0)), |ui| {
                    let (news_hdr, news_items): (&str, [(&str, &str, &str); 4]) = match lang {
                        Language::Vi => (
                            "CẬP NHẬT VYNX CLIENT",
                            [
                                ("v1.3", "Kho Modrinth & CurseForge", "Hỗ trợ Mods, Shaders, Resource Packs, Data Packs, Modpacks, xem Grid/List & bộ ảnh chụp."),
                                ("v1.3", "Nền 3D Parallax theo bản", "Màn hình Home đổi cảnh theo phiên bản Minecraft và lắc 3D mượt theo chuột."),
                                ("v1.2", "Giao diện trong game mới", "Khung menu góc dưới trái sắc nét, tương thích từ 1.16.5 đến 26.4.1+ & Crash Handler."),
                                ("v1.1", "Tài khoản & Skin Offline", "Hỗ trợ Microsoft OAuth, không giới hạn Alt và chỉnh sửa Skin trực tiếp."),
                            ],
                        ),
                        Language::Zh => (
                            "VYNX CLIENT 更新动态",
                            [
                                ("v1.3", "Modrinth + CurseForge 资源库", "支持模组、光影、材质包、数据包与整合包，网格/列表切换及多图预览。"),
                                ("v1.3", "版本主题 3D 视差背景", "首页背景随所选 Minecraft 版本动态切换，并跟随鼠标呈现 3D 视差。"),
                                ("v1.2", "全新游戏内主界面", "左下角精致菜单框架，兼容 1.16.5 至 26.4.1+，内置智能崩溃分析器。"),
                                ("v1.1", "微软登录与离线皮肤", "支持官方微软 OAuth、多离线账号与本地皮肤像素编辑器。"),
                            ],
                        ),
                        Language::En => (
                            "VYNX CLIENT NEWS",
                            [
                                ("v1.3", "Modrinth & CurseForge Hub", "Browse Mods, Shaders, Textures, Data Packs & Modpacks with Grid/List view & screenshot galleries."),
                                ("v1.3", "Version-Themed 3D Parallax", "Dynamic Minecraft version artwork on Home with smooth 3D mouse-tracking depth."),
                                ("v1.2", "In-Game Vynx UI & Crash Guard", "Ornate bottom-left in-game menu (1.16.5–26.4.1+), auto-hide & smart Crash Handler."),
                                ("v1.1", "Microsoft & Offline Skins", "Official Microsoft OAuth sign-in, unlimited Alts, and built-in offline skin painter."),
                            ],
                        ),
                    };

                    ui.horizontal(|ui| {
                        ui.label(RichText::new(news_hdr).font(FontId::new(12.0, FontFamily::Name("bold".into()))).color(pal().accent_text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            square_tag(ui, "NEW", VYNX_GREEN);
                        });
                    });
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().id_salt("home_news_scroll").auto_shrink([false, false]).show(ui, |ui| {
                        for (ver, title, body) in news_items {
                            Frame::new()
                                .fill(if pal().is_light { Color32::from_rgba_unmultiplied(236, 245, 232, 220) } else { Color32::from_rgba_unmultiplied(16, 28, 14, 190) })
                                .stroke(Stroke::new(1.0_f32, pal().border_line))
                                .inner_margin(Margin::symmetric(9, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        square_tag(ui, ver, pal().accent_text);
                                        ui.add(egui::Label::new(RichText::new(title).font(FontId::new(12.0, FontFamily::Name("bold".into()))).color(pal().text_main)).truncate());
                                    });
                                    ui.add_space(3.0);
                                    ui.add(egui::Label::new(RichText::new(body).size(11.0).color(pal().text_sub)).wrap());
                                });
                            ui.add_space(6.0);
                        }
                    });
                });
            }

            ui.add_space(10.0);

            if let Some(ref mc_ver) = mc_ver_opt {
                Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(s.edition).size(11.5).strong().color(pal().text_muted));
                        for loader in ModLoader::all() {
                            let supported = !self.loaders.loaded || self.loaders.supports(mc_ver, loader);
                            let selected = active_loader == loader && active_prof_id.is_none();
                            ui.add_enabled_ui(supported && !is_running && !is_downloading, |ui| {
                                let lbl = if !supported { format!("{} (N/A)", loader.label()) } else { loader.label().to_string() };
                                if boxy_small_button(ui, &lbl, selected).clicked() {
                                    self.state.settings.selected_profile_id = None;
                                    self.state.settings.selected_loader = Some(loader);
                                    save_state(&self.state);
                                }
                            });
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if boxy_small_button(ui, s.new_release, false).clicked() {
                                self.open_new_installation_modal(mc_ver.clone());
                            }
                        });
                    });
                });
            }

            ui.add_space(10.0);

            let launch_h = 60.0;
            let launch_rect = ui.allocate_space(Vec2::new(avail_w, launch_h)).1;

            let play_w = 232.0;
            let play_rect = Rect::from_min_max(Pos2::new(launch_rect.right() - play_w, launch_rect.top() + 2.0), Pos2::new(launch_rect.right(), launch_rect.bottom() - 2.0));

            let play_label = if is_running {
                s.stop
            } else if is_downloading {
                s.installing
            } else if is_installed {
                s.play
            } else {
                s.install_and_play
            };

            if draw_vynx_play_button(ui, "vynx_main_play", play_rect, play_label, is_running, !is_downloading && mc_ver_opt.is_some()) {
                if is_running {
                    self.stop_running_game();
                } else if let Some(ref ver) = mc_ver_opt {
                    self.request_play_with_loader(ver.clone(), active_loader, active_prof_id.clone(), active_custom_dir.clone(), ctx);
                }
            }

            let left_right = play_rect.left() - 20.0;
            let status_y = launch_rect.top() + 4.0;

            let status_text = if let Some(ref prog) = self.download_progress {
                format!("{} ({}%)", prog.message, (prog.percent * 100.0).round() as u32)
            } else if let Some(ref rv) = self.running_version {
                format!("{} {}", s.running, rv)
            } else if let Some(ref ver) = mc_ver_opt {
                if is_installed {
                    format!("{}  •  {} ({})", s.ready_to_play, ver, active_loader.label())
                } else {
                    format!("{}  •  {} ({})", s.ready_to_install, ver, active_loader.label())
                }
            } else {
                s.loading_versions.to_string()
            };

            let status_clip = Rect::from_min_max(Pos2::new(launch_rect.left(), status_y - 2.0), Pos2::new(left_right - 220.0, status_y + 26.0));
            ui.painter().with_clip_rect(status_clip).text(
                Pos2::new(launch_rect.left(), status_y + 11.0),
                Align2::LEFT_CENTER,
                status_text,
                FontId::proportional(13.0),
                if is_downloading { pal().accent_text } else { pal().text_sub },
            );

            let mut pick_anchor_pos = Pos2::new(left_right - 210.0, status_y);
            if let Some(ref prog) = self.download_progress.clone() {
                let is_locked = prog.is_critical_phase();
                let cancel_rect = Rect::from_min_size(Pos2::new(left_right - 84.0, status_y), Vec2::new(84.0, 24.0));
                let cr = ui.interact(cancel_rect, ui.id().with("cancel_dl_hero"), if is_locked { Sense::hover() } else { Sense::click() });
                let (c_bg, c_txt, c_brd) = if is_locked {
                    (Color32::from_rgb(56, 60, 56), Color32::from_rgb(138, 144, 138), Color32::from_rgb(76, 80, 76))
                } else if cr.hovered() {
                    (ERR_BTN, Color32::WHITE, ERR_BTN_TOP)
                } else {
                    (pal().bg_card, pal().text_main, pal().border_line)
                };
                ui.painter().rect_filled(cancel_rect, CornerRadius::ZERO, c_bg);
                ui.painter().rect_stroke(cancel_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, c_brd), StrokeKind::Inside);
                ui.painter().text(cancel_rect.center(), Align2::CENTER_CENTER, s.cancel, FontId::proportional(12.0), c_txt);
                if is_locked {
                    cr.on_hover_text(match lang {
                        Language::Vi => "Không thể hủy trong bước cài đặt quan trọng để tránh lỗi game.",
                        Language::Zh => "关键安装步骤中禁止取消，以防文件损坏。",
                        Language::En => "Cancel is locked during critical installation steps to prevent file corruption.",
                    });
                } else if cr.clicked() {
                    self.cancel_flag.store(true, Ordering::Relaxed);
                }
            } else if let Some(ref ver) = mc_ver_opt {
                let pick_w = 210.0;
                let pick_rect = Rect::from_min_size(Pos2::new(left_right - pick_w, status_y - 1.0), Vec2::new(pick_w, 26.0));
                pick_anchor_pos = Pos2::new(pick_rect.left(), pick_rect.top());
                let pr = ui.interact(pick_rect, ui.id().with("vynx_ver_pick"), Sense::click());
                ui.painter().rect_filled(pick_rect, CornerRadius::ZERO, if pr.hovered() || self.version_dropdown_open { pal().bg_hover } else { pal().bg_panel });
                ui.painter().rect_stroke(pick_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, if pr.hovered() || self.version_dropdown_open { VYNX_GREEN } else { pal().border_line }), StrokeKind::Inside);
                let pick_lbl = if let Some(ref prof) = active_prof { prof.name.clone() } else { format!("{} [{}]", ver, active_loader.short_tag()) };
                let text_clip = Rect::from_min_max(pick_rect.min + Vec2::new(8.0, 0.0), Pos2::new(pick_rect.right() - 24.0, pick_rect.bottom()));
                ui.painter().with_clip_rect(text_clip).text(
                    Pos2::new(pick_rect.left() + 10.0, pick_rect.center().y),
                    Align2::LEFT_CENTER,
                    pick_lbl,
                    FontId::new(12.0, FontFamily::Name("bold".into())),
                    pal().text_main,
                );
                // Crisp vector chevron centered vertically inside the picker
                let cx = pick_rect.right() - 13.0;
                let cy = pick_rect.center().y;
                let pts = if self.version_dropdown_open {
                    vec![Pos2::new(cx - 4.0, cy + 2.0), Pos2::new(cx, cy - 2.5), Pos2::new(cx + 4.0, cy + 2.0)]
                } else {
                    vec![Pos2::new(cx - 4.0, cy - 2.0), Pos2::new(cx, cy + 2.5), Pos2::new(cx + 4.0, cy - 2.0)]
                };
                ui.painter().add(egui::Shape::line(pts, Stroke::new(1.6_f32, pal().accent_text)));
                if pr.clicked() && !is_running { self.version_dropdown_open = !self.version_dropdown_open; }
            }

            let bar_rect = Rect::from_min_max(Pos2::new(launch_rect.left(), launch_rect.bottom() - 18.0), Pos2::new(left_right, launch_rect.bottom() - 4.0));
            let target_fill = if let Some(ref prog) = self.download_progress {
                prog.percent
            } else if is_running || is_installed {
                1.0
            } else {
                0.0
            };
            let smooth_fill = ctx.animate_value_with_time(egui::Id::new("vynx_prog_fill"), target_fill, 0.22);
            draw_smooth_progress_bar(ui.painter(), bar_rect, smooth_fill, !is_downloading && !is_running, is_downloading, time);

            ui.add_space(8.0);

            // Compact bottom quick-info bar (keeps Home cleanly non-scrolling!)
            Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(14, 7)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let acc_txt = active_acc
                        .as_ref()
                        .map(|a| format!("{} ({})", a.username, if a.account_type == AccountType::Microsoft { "MS" } else { "Alt" }))
                        .unwrap_or_else(|| "—".to_string());
                    ui.label(RichText::new(format!("{}: ", s.account)).size(11.5).color(pal().text_muted));
                    ui.label(RichText::new(acc_txt).size(11.5).strong().color(pal().text_main));
                    ui.add_space(14.0);
                    ui.label(RichText::new(format!("{}: ", s.memory)).size(11.5).color(pal().text_muted));
                    ui.label(RichText::new(format!("{}–{} MB", self.state.settings.min_ram_mb, self.state.settings.max_ram_mb)).size(11.5).strong().color(pal().text_main));
                    ui.add_space(14.0);
                    ui.label(RichText::new(format!("{}: ", s.active_mods)).size(11.5).color(pal().text_muted));
                    ui.label(RichText::new(format!("{}", self.installed_mods.iter().filter(|m| m.enabled).count())).size(11.5).strong().color(pal().accent_text));

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_small_button(ui, s.open_folder, false).clicked() {
                            let p = active_custom_dir.clone().unwrap_or_else(|| PathBuf::from(&self.state.settings.game_dir));
                            let _ = std::fs::create_dir_all(&p);
                            let _ = open::that(&p);
                        }
                        if let Some(ref acc) = active_acc {
                            if acc.account_type == AccountType::Offline && boxy_small_button(ui, s.edit_skin, true).clicked() {
                                self.skin_editor.open_for(acc.id.clone(), acc.username.clone(), acc.skin_path.as_deref(), acc.skin_slim);
                            }
                        }
                    });
                });
            });

            // Floating Version Picker Popup (never pushes or scrolls the Hero!)
            if self.version_dropdown_open {
                let custom_profs = self.state.installations.clone();
                let quick_list: Vec<VersionInfo> = self
                    .catalog
                    .versions
                    .iter()
                    .filter(|v| {
                        v.url.is_some()
                            && ((v.version_type == "release" && self.state.settings.show_releases)
                                || (v.version_type == "snapshot" && self.state.settings.show_snapshots)
                                || ((v.version_type == "old_beta" || v.version_type == "old_alpha") && self.state.settings.show_historical))
                    })
                    .take(40)
                    .cloned()
                    .collect();

                let pop_w = 340.0_f32;
                let pop_h = 270.0_f32;
                let pop_pos = Pos2::new((pick_anchor_pos.x + 210.0 - pop_w).max(230.0), (pick_anchor_pos.y - pop_h - 8.0).max(46.0));
                egui::Area::new(egui::Id::new("vynx_quick_ver_popup"))
                    .fixed_pos(pop_pos)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, VYNX_GREEN)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(s.select_ver_profile).size(12.0).strong().color(pal().accent_text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if boxy_small_button(ui, s.close, false).clicked() { self.version_dropdown_open = false; }
                                    if boxy_small_button(ui, s.all_versions, false).clicked() {
                                        self.version_dropdown_open = false;
                                        self.tab = Tab::Installations;
                                    }
                                });
                            });
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical().max_height(215.0).show(ui, |ui| {
                                if !custom_profs.is_empty() {
                                    ui.label(RichText::new(s.my_installs_packs).size(10.5).strong().color(pal().text_muted));
                                    for prof in custom_profs {
                                        let is_sel = self.state.settings.selected_profile_id.as_deref() == Some(prof.id.as_str());
                                        let r_rect = ui.allocate_space(Vec2::new(ui.available_width(), 28.0)).1;
                                        let r = ui.interact(r_rect, ui.id().with(("qp", &prof.id)), Sense::click());
                                        ui.painter().rect_filled(r_rect, CornerRadius::ZERO, if is_sel { pal().bg_active_nav } else if r.hovered() { pal().bg_hover } else { Color32::TRANSPARENT });
                                        ui.painter().text(Pos2::new(r_rect.left() + 10.0, r_rect.center().y), Align2::LEFT_CENTER, format!("{} ({} • {})", prof.name, prof.mc_version, prof.loader.label()), FontId::proportional(12.5), pal().accent_text);
                                        if r.clicked() {
                                            self.state.settings.selected_profile_id = Some(prof.id);
                                            self.state.settings.selected_version = Some(prof.mc_version);
                                            self.state.settings.selected_loader = Some(prof.loader);
                                            save_state(&self.state);
                                            self.refresh_installed_mods();
                                            self.version_dropdown_open = false;
                                        }
                                    }
                                    ui.add_space(6.0);
                                }

                                ui.label(RichText::new(s.releases_snapshots).size(10.5).strong().color(pal().text_muted));
                                for v in quick_list {
                                    let is_sel = self.state.settings.selected_profile_id.is_none() && self.state.settings.selected_version.as_deref() == Some(v.id.as_str());
                                    let r_rect = ui.allocate_space(Vec2::new(ui.available_width(), 28.0)).1;
                                    let r = ui.interact(r_rect, ui.id().with(("qv", &v.id)), Sense::click());
                                    ui.painter().rect_filled(r_rect, CornerRadius::ZERO, if is_sel { pal().bg_active_nav } else if r.hovered() { pal().bg_hover } else { Color32::TRANSPARENT });
                                    ui.painter().text(Pos2::new(r_rect.left() + 10.0, r_rect.center().y), Align2::LEFT_CENTER, &v.id, FontId::new(12.5, FontFamily::Name("bold".into())), pal().text_main);
                                    ui.painter().text(Pos2::new(r_rect.left() + 150.0, r_rect.center().y), Align2::LEFT_CENTER, version_type_label(&v.version_type), FontId::proportional(11.0), if v.version_type == "snapshot" { WARN_AMBER } else { pal().text_sub });
                                    if v.installed {
                                        ui.painter().text(Pos2::new(r_rect.right() - 10.0, r_rect.center().y), Align2::RIGHT_CENTER, "INSTALLED", FontId::new(10.0, FontFamily::Name("bold".into())), pal().accent_text);
                                    }
                                    if r.clicked() {
                                        self.state.settings.selected_profile_id = None;
                                        self.state.settings.selected_version = Some(v.id.clone());
                                        let cur_l = self.active_loader();
                                        if self.loaders.loaded && !self.loaders.supports(&v.id, cur_l) {
                                            self.state.settings.selected_loader = Some(ModLoader::Vanilla);
                                        }
                                        save_state(&self.state);
                                        self.refresh_installed_mods();
                                        self.version_dropdown_open = false;
                                    }
                                }
                            });
                        });
                    });
            }
        });
    }

    fn open_new_installation_modal(&mut self, default_mc: String) {
        self.new_inst_version = default_mc.clone();
        self.new_inst_loader = ModLoader::Vanilla;
        self.new_inst_name = format!("{} Vanilla", default_mc);
        self.new_inst_separate_dir = false;
        self.new_inst_ver_search.clear();
        self.new_inst_show_snapshots = false;
        self.new_inst_open = true;
    }
}

// ============================================================================
// Mods, Textures, Shaders, Data Packs & Modpacks (Modrinth + CurseForge)
// ============================================================================

impl VynxClientApp {
    fn render_mods_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let lang = self.state.settings.language;
        let time = ctx.input(|i| i.time);
        let (mc_ver_opt, active_loader, _, _) = self.active_mc_version_and_loader();
        let active_ct = match self.mods_subtab {
            ModsSubTab::Browse(ct) => ct,
            ModsSubTab::Installed => self.installed_folder_type,
        };
        let target_dir = self.active_content_dir(active_ct);

        Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
            page_header(ui, s.mods_title, s.mods_sub, 210.0, |ui| {
                if boxy_small_button(ui, s.open_mods_dir, false).clicked() {
                    let _ = std::fs::create_dir_all(&target_dir);
                    let _ = open::that(&target_dir);
                }
                if boxy_small_button(ui, s.add_local_jar, true).clicked() {
                    if let Some(files) = rfd::FileDialog::new().add_filter("Mod / Pack", &["jar", "zip"]).pick_files() {
                        let mut added = 0;
                        for f in files { if import_local_mod(&f, &target_dir).is_ok() { added += 1; } }
                        if added > 0 {
                            self.refresh_installed_mods();
                            self.show_toast(format!("Added {} file(s).", added), false);
                        }
                    }
                }
            });

            ui.add_space(8.0);

            // Row 1: Content Type Tabs (Mods | Textures | Shaders | Data Packs | Modpacks | Installed)
            let (lbl_tex, lbl_shd, lbl_dp) = match lang {
                Language::Vi => ("Resource Packs", "Shaders", "Data Packs"),
                Language::Zh => ("材质包", "光影", "数据包"),
                Language::En => ("Textures", "Shaders", "Data Packs"),
            };
            Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let tabs = [
                        (ModsSubTab::Browse(ContentType::Mod), s.browse_mods),
                        (ModsSubTab::Browse(ContentType::ResourcePack), lbl_tex),
                        (ModsSubTab::Browse(ContentType::Shader), lbl_shd),
                        (ModsSubTab::Browse(ContentType::DataPack), lbl_dp),
                        (ModsSubTab::Browse(ContentType::Modpack), s.modpacks),
                    ];
                    for (sub, lbl) in tabs {
                        if boxy_small_button(ui, lbl, self.mods_subtab == sub).clicked() {
                            self.mods_subtab = sub;
                            self.mods_category = None;
                            self.trigger_mods_search(ctx);
                        }
                    }
                    if boxy_small_button(ui, &format!("{} ({})", s.installed_mods, self.installed_mods.len()), self.mods_subtab == ModsSubTab::Installed).clicked() {
                        self.mods_subtab = ModsSubTab::Installed;
                        self.refresh_installed_mods();
                    }

                    // Right side: Grid / List view toggle!
                    if self.mods_subtab != ModsSubTab::Installed {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if boxy_small_button(ui, "≡ List", !self.mods_grid_view).clicked() {
                                self.mods_grid_view = false;
                            }
                            if boxy_small_button(ui, "⊞ Grid", self.mods_grid_view).clicked() {
                                self.mods_grid_view = true;
                            }
                        });
                    }
                });

                // Row 2: Source filter (All / Modrinth / CurseForge) + Search + Sort + Version Filter
                if self.mods_subtab != ModsSubTab::Installed {
                    ui.add_space(7.0);
                    ui.horizontal_wrapped(|ui| {
                        let r = vynx_search_box(ui, &mut self.mods_query, "Sodium, Iris, JEI, BSL, Faithful...", 200.0);
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.trigger_mods_search(ctx);
                        }
                        if boxy_small_button(ui, if self.mods_searching { "..." } else { s.search_btn }, true).clicked() && !self.mods_searching {
                            self.trigger_mods_search(ctx);
                        }

                        ui.add_space(4.0);
                        for (src, lbl) in [
                            (ModSource::All, s.all),
                            (ModSource::Modrinth, "Modrinth"),
                            (ModSource::CurseForge, "CurseForge"),
                        ] {
                            if boxy_tiny_button(ui, lbl, self.mods_source == src).clicked() {
                                self.mods_source = src;
                                self.trigger_mods_search(ctx);
                            }
                        }

                        ui.add_space(4.0);
                        let sort_lbl = match self.mods_sort {
                            ModSort::Downloads => "Sort: Downloads",
                            ModSort::Relevance => "Sort: Relevance",
                            ModSort::Updated => "Sort: Updated",
                            ModSort::Newest => "Sort: Newest",
                        };
                        if boxy_tiny_button(ui, sort_lbl, false).clicked() {
                            self.mods_sort = match self.mods_sort {
                                ModSort::Downloads => ModSort::Relevance,
                                ModSort::Relevance => ModSort::Updated,
                                ModSort::Updated => ModSort::Newest,
                                ModSort::Newest => ModSort::Downloads,
                            };
                            self.trigger_mods_search(ctx);
                        }

                        let filter_lbl = format!("{}", mc_ver_opt.as_deref().unwrap_or("version"));
                        if ui.checkbox(&mut self.mods_filter_active_ver, filter_lbl).changed() {
                            self.trigger_mods_search(ctx);
                        }
                    });
                }
            });

            if let Some(ref prog) = self.download_progress.clone() {
                ui.add_space(8.0);
                Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, VYNX_GREEN)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&prog.message).size(12.0).color(pal().text_main));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if draw_cancel_small_button(ui, s.cancel, prog.is_critical_phase(), lang) {
                                self.cancel_flag.store(true, Ordering::Relaxed);
                            }
                            ui.label(RichText::new(format!("{}%", (prog.percent * 100.0).round() as u32)).font(FontId::monospace(12.0)).color(pal().accent_text));
                        });
                    });
                    ui.add_space(5.0);
                    let r = ui.allocate_space(Vec2::new(ui.available_width(), 10.0)).1;
                    draw_smooth_progress_bar(ui.painter(), r, prog.percent, false, true, time);
                });
            }

            if self.mods_subtab == ModsSubTab::Browse(ContentType::Mod) && matches!(active_loader, ModLoader::Vanilla | ModLoader::OptiFine) {
                ui.add_space(6.0);
                Frame::new().fill(pal().bg_card).stroke(Stroke::new(1.0_f32, WARN_AMBER)).inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(s.mods_tip_vanilla).size(11.5).color(WARN_AMBER));
                });
            }

            ui.add_space(8.0);

            if self.mods_subtab == ModsSubTab::Installed {
                ui.horizontal(|ui| {
                    for (ct, lbl) in [
                        (ContentType::Mod, s.browse_mods),
                        (ContentType::ResourcePack, lbl_tex),
                        (ContentType::Shader, lbl_shd),
                        (ContentType::DataPack, lbl_dp),
                    ] {
                        if boxy_tiny_button(ui, lbl, self.installed_folder_type == ct).clicked() {
                            self.installed_folder_type = ct;
                            self.refresh_installed_mods();
                        }
                    }
                });
                ui.add_space(6.0);

                let mods_snap = self.installed_mods.clone();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if mods_snap.is_empty() {
                        Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::same(28)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| { ui.label(RichText::new(s.no_mods_installed).size(13.5).color(pal().text_sub)); });
                        });
                        return;
                    }
                    for m in mods_snap {
                        Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, if m.enabled { pal().border_line } else { pal().border_dark })).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                square_tag(ui, if m.enabled { "ON" } else { "OFF" }, if m.enabled { pal().accent_text } else { pal().text_muted });
                                ui.add(egui::Label::new(RichText::new(&m.file_name).font(FontId::monospace(12.0)).color(if m.enabled { pal().text_main } else { pal().text_muted })).truncate());
                                ui.label(RichText::new(format!("{} KB", (m.size_bytes / 1024).max(1))).size(11.0).color(pal().text_muted));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if boxy_small_button(ui, s.delete, false).clicked() {
                                        if let Ok(()) = delete_mod(&m.full_path) { self.refresh_installed_mods(); }
                                    }
                                    if boxy_small_button(ui, if m.enabled { s.disable } else { s.enable }, !m.enabled).clicked() {
                                        if let Ok(()) = toggle_mod(&m.full_path) { self.refresh_installed_mods(); }
                                    }
                                });
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            } else {
                // Split into Left Category Sidebar + Main Grid/List Results!
                let results_snap = self.mods_results.clone();
                let busy_id = self.mods_busy_id.clone();
                let mut open_detail_for: Option<ModSearchItem> = None;
                let mut install_for: Option<ModSearchItem> = None;
                let mut cat_changed = false;

                let categories: &[(&str, &str)] = match active_ct {
                    ContentType::Shader => &[
                        ("", "All"),
                        ("realistic", "Realistic"),
                        ("semi-realistic", "Semi-Realistic"),
                        ("vanilla-like", "Vanilla-Like"),
                        ("fantasy", "Fantasy"),
                        ("cartoon", "Cartoon"),
                        ("low", "Low-End"),
                        ("high", "High-End"),
                    ],
                    ContentType::ResourcePack => &[
                        ("", "All"),
                        ("simplistic", "Simplistic"),
                        ("realistic", "Realistic"),
                        ("combat", "PvP / Combat"),
                        ("tweaks", "Tweaks"),
                        ("gui", "GUI"),
                        ("vanilla-like", "Vanilla-Like"),
                        ("medieval", "Medieval"),
                        ("16x", "16x"),
                        ("32x", "32x"),
                    ],
                    _ => &[
                        ("", "All"),
                        ("adventure", "Adventure"),
                        ("decoration", "Decoration"),
                        ("economy", "Economy"),
                        ("equipment", "Equipment"),
                        ("food", "Food"),
                        ("library", "Library"),
                        ("magic", "Magic"),
                        ("management", "Management"),
                        ("minigame", "Minigame"),
                        ("mobs", "Mobs"),
                        ("optimization", "Optimization"),
                        ("social", "Social"),
                        ("storage", "Storage"),
                        ("technology", "Technology"),
                        ("utility", "Utility"),
                    ],
                };

                let total_h = (ui.available_height() - 10.0).max(260.0);
                let total_row_w = ui.available_width();
                let split_gap = 10.0;
                let cat_inner_w = 130.0;
                let cat_outer_w = cat_inner_w + 18.0; // 8px margin * 2 + 1px stroke * 2
                let right_w = (total_row_w - cat_outer_w - split_gap).max(240.0);

                // Allocate one single outer body rect and place Left Categories + Right Results as independent
                // top-down children via `new_child` so cursors can NEVER rewind or inherit horizontal layout.
                let (body_rect, _) = ui.allocate_exact_size(Vec2::new(total_row_w, total_h), Sense::hover());
                let cat_outer_rect = Rect::from_min_size(body_rect.min, Vec2::new(cat_outer_w, total_h));
                let right_outer_rect = Rect::from_min_size(
                    Pos2::new(cat_outer_rect.right() + split_gap, body_rect.top()),
                    Vec2::new(right_w, total_h),
                );

                // Left Category Filter Sidebar (pixel-exact width & height, strictly vertical!)
                ui.painter().rect_filled(cat_outer_rect, CornerRadius::ZERO, pal().bg_panel);
                ui.painter().rect_stroke(cat_outer_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);

                let cat_content_rect = cat_outer_rect.shrink(9.0);
                {
                    let mut cat_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("mod_cat_pane")
                            .max_rect(cat_content_rect)
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    cat_ui.set_clip_rect(cat_content_rect.intersect(ui.clip_rect()));
                    cat_ui.set_width(cat_content_rect.width());
                    cat_ui.label(RichText::new("CATEGORIES").size(10.5).strong().color(pal().text_muted));
                    cat_ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .id_salt("mod_cat_scroll")
                        .max_height((cat_content_rect.height() - 22.0).max(120.0))
                        .auto_shrink([false, false])
                        .show(&mut cat_ui, |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let item_w = (cat_content_rect.width() - 4.0).max(80.0);
                                for &(cat_key, cat_lbl) in categories {
                                    let is_sel = match &self.mods_category {
                                        None => cat_key.is_empty(),
                                        Some(c) => c == cat_key,
                                    };
                                    let (r_rect, r) = ui.allocate_exact_size(Vec2::new(item_w, 24.0), Sense::click());
                                    if is_sel || r.hovered() {
                                        ui.painter().rect_filled(r_rect, CornerRadius::ZERO, if is_sel { pal().bg_active_nav } else { pal().bg_hover });
                                    }
                                    if is_sel {
                                        ui.painter().rect_filled(Rect::from_min_size(r_rect.min, Vec2::new(2.5, r_rect.height())), CornerRadius::ZERO, VYNX_GREEN);
                                    }
                                    ui.painter().text(
                                        Pos2::new(r_rect.left() + 8.0, r_rect.center().y),
                                        Align2::LEFT_CENTER,
                                        cat_lbl,
                                        FontId::proportional(12.0),
                                        if is_sel { pal().accent_text } else { pal().text_sub },
                                    );
                                    if r.clicked() {
                                        self.mods_category = if cat_key.is_empty() { None } else { Some(cat_key.to_string()) };
                                        cat_changed = true;
                                    }
                                }
                            });
                        });
                }

                // Main Grid / List Scroll Area (EXPLICIT top-down vertical layout via independent new_child!)
                {
                    let mut right_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("mod_results_pane")
                            .max_rect(right_outer_rect)
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    right_ui.set_clip_rect(right_outer_rect.intersect(ui.clip_rect()));
                    egui::ScrollArea::vertical()
                        .id_salt("mods_main_scroll")
                        .max_height(total_h)
                        .auto_shrink([false, false])
                        .show(&mut right_ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width((right_w - 14.0).max(200.0));
                                if self.mods_searching && results_snap.is_empty() {
                                    ui.label(RichText::new("Searching Modrinth & CurseForge...").color(pal().accent_text));
                                    return;
                                }
                                if results_snap.is_empty() {
                                    Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::same(28)).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.vertical_centered(|ui| { ui.label(RichText::new(s.no_results).size(13.5).color(pal().text_sub)); });
                                    });
                                    return;
                                }

                                if self.mods_grid_view {
                                    let scrollbar_pad = 14.0;
                                    let grid_w = (right_w - scrollbar_pad).max(200.0);
                                    let cols = if grid_w >= 620.0 { 3 } else if grid_w >= 390.0 { 2 } else { 1 };
                                    let gap = 10.0;
                                    let card_w = ((grid_w - gap * (cols as f32 - 1.0)) / cols as f32).floor().max(150.0);
                                    let card_h = 216.0_f32;
                                    let total_rows_w = card_w * (cols as f32) + gap * (cols as f32 - 1.0);
                                    let left_pad = ((grid_w - total_rows_w) * 0.5).max(0.0).floor();

                                    ui.spacing_mut().item_spacing.y = gap;
                                    for (row_idx, row) in results_snap.chunks(cols).enumerate() {
                                        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(grid_w, card_h), Sense::hover());
                                        let mut row_ui = ui.new_child(
                                            egui::UiBuilder::new()
                                                .id_salt(("mod_grid_row", row_idx))
                                                .max_rect(row_rect)
                                                .layout(Layout::top_down(Align::LEFT)),
                                        );
                                        row_ui.set_clip_rect(row_rect.intersect(ui.clip_rect()));

                                        for (col_idx, item) in row.iter().enumerate() {
                                            let is_this_busy = busy_id.as_deref() == Some(item.project_id.as_str());
                                            let icon_tex = self.mod_icon_textures.get(&item.project_id).cloned();
                                            let cover_tex = self.mod_cover_textures.get(&item.project_id).cloned();
                                            let is_cf = item.source == ModSource::CurseForge;

                                            let card_rect = Rect::from_min_size(
                                                Pos2::new(row_rect.left() + left_pad + (col_idx as f32) * (card_w + gap), row_rect.top()),
                                                Vec2::new(card_w, card_h),
                                            );
                                            let cp = row_ui.painter().with_clip_rect(card_rect.intersect(row_ui.clip_rect()));

                                            cp.rect_filled(card_rect, CornerRadius::ZERO, pal().bg_panel);

                                            let banner_r = Rect::from_min_size(card_rect.min + Vec2::new(1.0, 1.0), Vec2::new(card_w - 2.0, 74.0));
                                            if let Some(ref ctex) = cover_tex {
                                                cp.image(ctex.id(), banner_r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                                cp.rect_filled(banner_r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(8, 14, 8, 95));
                                            } else {
                                                cp.rect_filled(banner_r, CornerRadius::ZERO, pal().bg_card);
                                            }

                                            let badge_col = if is_cf { Color32::from_rgb(241, 100, 54) } else { VYNX_GREEN };
                                            let badge_txt = if is_cf { "CF" } else { "MR" };
                                            let br = Rect::from_min_size(Pos2::new(banner_r.right() - 34.0, banner_r.top() + 6.0), Vec2::new(28.0, 17.0));
                                            cp.rect_filled(br, CornerRadius::ZERO, badge_col);
                                            cp.text(br.center(), Align2::CENTER_CENTER, badge_txt, FontId::new(10.0, FontFamily::Name("bold".into())), Color32::WHITE);

                                            let ico_r = Rect::from_min_size(Pos2::new(card_rect.left() + 11.0, banner_r.bottom() - 36.0), Vec2::splat(44.0));
                                            cp.rect_filled(ico_r, CornerRadius::ZERO, pal().bg_inset);
                                            if let Some(ref itex) = icon_tex {
                                                cp.image(itex.id(), ico_r.shrink(1.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                            } else {
                                                let ch = item.title.chars().next().unwrap_or('M').to_ascii_uppercase().to_string();
                                                cp.text(ico_r.center(), Align2::CENTER_CENTER, ch, FontId::new(18.0, FontFamily::Name("bold".into())), pal().accent_text);
                                            }
                                            cp.rect_stroke(ico_r, CornerRadius::ZERO, Stroke::new(1.5_f32, pal().border_bright), StrokeKind::Inside);

                                            let text_x = card_rect.left() + 11.0;
                                            let text_w = (card_w - 22.0).max(80.0);
                                            let title_r = Rect::from_min_size(Pos2::new(text_x, banner_r.bottom() + 14.0), Vec2::new(text_w, 18.0));
                                            let mut title_job = LayoutJob::single_section(
                                                item.title.clone(),
                                                TextFormat {
                                                    font_id: FontId::new(13.5, FontFamily::Name("bold".into())),
                                                    color: pal().text_main,
                                                    ..Default::default()
                                                },
                                            );
                                            title_job.wrap.max_width = text_w;
                                            title_job.wrap.max_rows = 1;
                                            title_job.wrap.break_anywhere = true;
                                            let title_galley = row_ui.painter().layout_job(title_job);
                                            cp.with_clip_rect(title_r.intersect(row_ui.clip_rect())).galley(title_r.left_top(), title_galley, pal().text_main);

                                            let meta_r = Rect::from_min_size(Pos2::new(text_x, title_r.bottom() + 2.0), Vec2::new(text_w, 15.0));
                                            let meta_str = format!("by {} • {}", item.author, format_downloads(item.downloads));
                                            let mut meta_job = LayoutJob::single_section(
                                                meta_str,
                                                TextFormat {
                                                    font_id: FontId::proportional(10.5),
                                                    color: pal().text_muted,
                                                    ..Default::default()
                                                },
                                            );
                                            meta_job.wrap.max_width = text_w;
                                            meta_job.wrap.max_rows = 1;
                                            meta_job.wrap.break_anywhere = true;
                                            let meta_galley = row_ui.painter().layout_job(meta_job);
                                            cp.with_clip_rect(meta_r.intersect(row_ui.clip_rect())).galley(meta_r.left_top(), meta_galley, pal().text_muted);

                                            let desc_r = Rect::from_min_size(Pos2::new(text_x, meta_r.bottom() + 6.0), Vec2::new(text_w, 42.0));
                                            let mut desc_job = LayoutJob::single_section(
                                                item.description.clone(),
                                                TextFormat {
                                                    font_id: FontId::proportional(11.0),
                                                    color: pal().text_sub,
                                                    ..Default::default()
                                                },
                                            );
                                            desc_job.wrap.max_width = text_w;
                                            desc_job.wrap.max_rows = 3;
                                            let desc_galley = row_ui.painter().layout_job(desc_job);
                                            cp.with_clip_rect(desc_r.intersect(row_ui.clip_rect())).galley(desc_r.left_top(), desc_galley, pal().text_sub);

                                            let click_area = Rect::from_min_max(card_rect.min, Pos2::new(card_rect.right(), card_rect.bottom() - 40.0));
                                            let card_click = row_ui.interact(click_area, row_ui.id().with(("gcard", &item.project_id)), Sense::click());
                                            if card_click.clicked() {
                                                open_detail_for = Some(item.clone());
                                            }

                                            cp.rect_stroke(
                                                card_rect,
                                                CornerRadius::ZERO,
                                                Stroke::new(1.0_f32, if card_click.hovered() { VYNX_GREEN } else { pal().border_line }),
                                                StrokeKind::Inside,
                                            );

                                            let btn_y = card_rect.bottom() - 36.0;
                                            let btn_h = 26.0;
                                            let btn_lbl = if is_this_busy { "..." } else if item.content_type == ContentType::Modpack { s.install_pack } else { s.install };
                                            let install_w = if item.content_type == ContentType::Modpack { 96.0 } else { 62.0 };
                                            let install_rect = Rect::from_min_size(Pos2::new(text_x, btn_y), Vec2::new(install_w, btn_h));
                                            let info_rect = Rect::from_min_size(Pos2::new(install_rect.right() + 6.0, btn_y), Vec2::new(46.0, btn_h));

                                            let install_btn = egui::Button::new(RichText::new(btn_lbl).size(11.5).strong().color(Color32::WHITE))
                                                .fill(VYNX_GREEN)
                                                .stroke(Stroke::new(1.0_f32, VYNX_GREEN_TOP))
                                                .corner_radius(CornerRadius::ZERO);
                                            if row_ui.put(install_rect, install_btn).clicked() && busy_id.is_none() && self.download_progress.is_none() {
                                                install_for = Some(item.clone());
                                            }

                                            let info_btn = egui::Button::new(RichText::new("Info").size(11.5).strong().color(pal().text_main))
                                                .fill(pal().bg_card)
                                                .stroke(Stroke::new(1.0_f32, pal().border_line))
                                                .corner_radius(CornerRadius::ZERO);
                                            if row_ui.put(info_rect, info_btn).clicked() {
                                                open_detail_for = Some(item.clone());
                                            }
                                        }
                                    }
                                    ui.add_space(6.0);
                                } else {
                                    // Clean Compact List View (strictly vertical!)
                                    let list_w = (right_w - 14.0).max(200.0);
                                    for item in results_snap {
                                        let is_this_busy = busy_id.as_deref() == Some(item.project_id.as_str());
                                        let icon_tex = self.mod_icon_textures.get(&item.project_id).cloned();
                                        let is_cf = item.source == ModSource::CurseForge;
                                        Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                                            ui.set_width((list_w - 26.0).max(160.0));
                                            let total_w = ui.available_width();
                                            ui.horizontal(|ui| {
                                                let ico_rect = ui.allocate_space(Vec2::splat(48.0)).1;
                                                if let Some(ref tex) = icon_tex {
                                                    ui.painter().rect_filled(ico_rect, CornerRadius::ZERO, pal().bg_inset);
                                                    ui.painter().image(tex.id(), ico_rect.shrink(1.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                                    ui.painter().rect_stroke(ico_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);
                                                } else {
                                                    ui.painter().rect_filled(ico_rect, CornerRadius::ZERO, pal().bg_card);
                                                    ui.painter().rect_stroke(ico_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);
                                                    let ch = item.title.chars().next().unwrap_or('M').to_ascii_uppercase().to_string();
                                                    ui.painter().text(ico_rect.center(), Align2::CENTER_CENTER, ch, FontId::new(20.0, FontFamily::Name("bold".into())), pal().accent_text);
                                                }
                                                ui.add_space(10.0);

                                                ui.allocate_ui(Vec2::new((total_w - 220.0).max(120.0), 48.0), |ui| {
                                                    ui.vertical(|ui| {
                                                        ui.horizontal_wrapped(|ui| {
                                                            square_tag(ui, if is_cf { "CURSEFORGE" } else { "MODRINTH" }, if is_cf { Color32::from_rgb(241, 100, 54) } else { pal().accent_text });
                                                            let tr = ui.add(egui::Label::new(RichText::new(&item.title).font(FontId::new(13.5, FontFamily::Name("bold".into()))).color(pal().text_main)).sense(Sense::click()));
                                                            if tr.clicked() { open_detail_for = Some(item.clone()); }
                                                            ui.label(RichText::new(format!("by {}", item.author)).size(11.0).color(pal().text_muted));
                                                            square_tag(ui, &format_downloads(item.downloads), pal().accent_text);
                                                        });
                                                        ui.add_space(2.0);
                                                        ui.add(egui::Label::new(RichText::new(&item.description).size(11.5).color(pal().text_sub)).wrap());
                                                    });
                                                });

                                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                    let btn_lbl = if is_this_busy { "..." } else if item.content_type == ContentType::Modpack { s.install_pack } else { s.install };
                                                    if boxy_small_button(ui, btn_lbl, true).clicked() && busy_id.is_none() && self.download_progress.is_none() {
                                                        install_for = Some(item.clone());
                                                    }
                                                    if boxy_small_button(ui, "Info", false).clicked() {
                                                        open_detail_for = Some(item.clone());
                                                    }
                                                });
                                            });
                                        });
                                        ui.add_space(5.0);
                                    }
                                }
                                ui.add_space(10.0);
                            });
                        });
                }

                if cat_changed {
                    self.trigger_mods_search(ctx);
                }
                if let Some(it) = open_detail_for {
                    self.open_mod_detail(it, ctx);
                }
                if let Some(it) = install_for {
                    self.trigger_install_mod(it, ctx);
                }
            }
        });
    }

    fn render_installations_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let time = ctx.input(|i| i.time);
        let is_downloading = self.download_progress.is_some();
        let is_running = self.running_version.is_some();

        Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
            page_header(ui, s.inst_title, s.inst_sub, 250.0, |ui| {
                let def_mc = self.state.settings.selected_version.clone().or_else(|| self.catalog.latest_release.clone()).unwrap_or_else(|| "1.21.4".to_string());
                if boxy_medium_button(ui, s.new_installation, true).clicked() {
                    self.open_new_installation_modal(def_mc);
                }
                let lbl = if self.refreshing_catalog { s.refreshing } else { s.refresh };
                if boxy_medium_button(ui, lbl, false).clicked() && !self.refreshing_catalog {
                    self.trigger_catalog_refresh(ctx);
                    self.trigger_loader_refresh(ctx);
                }
            });

            ui.add_space(10.0);

            Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(s.search).size(11.0).strong().color(pal().text_muted));
                    vynx_search_box(ui, &mut self.search_query, "1.21.4, 25w, 1.8.9...", 200.0);
                    ui.add_space(10.0);
                    if ui.checkbox(&mut self.state.settings.show_releases, s.releases).changed() { save_state(&self.state); }
                    if ui.checkbox(&mut self.state.settings.show_snapshots, s.snapshots).changed() { save_state(&self.state); }
                    if ui.checkbox(&mut self.state.settings.show_historical, s.historical).changed() { save_state(&self.state); }
                    ui.checkbox(&mut self.filter_installed_only, s.installed);
                });
            });

            if let Some(ref prog) = self.download_progress.clone() {
                ui.add_space(10.0);
                Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, VYNX_GREEN)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} — {}", prog.version_id, prog.message)).color(pal().text_main).size(12.5));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if draw_cancel_small_button(ui, s.cancel, prog.is_critical_phase(), self.state.settings.language) {
                                self.cancel_flag.store(true, Ordering::Relaxed);
                            }
                            ui.label(RichText::new(format!("{}%", (prog.percent * 100.0).round() as u32)).font(FontId::monospace(12.0)).color(pal().accent_text));
                        });
                    });
                    ui.add_space(6.0);
                    let bar_r = ui.allocate_space(Vec2::new(ui.available_width(), 12.0)).1;
                    draw_smooth_progress_bar(ui.painter(), bar_r, prog.percent, false, true, time);
                });
            }

            ui.add_space(10.0);

            let q = self.search_query.trim().to_lowercase();
            let filtered: Vec<VersionInfo> = self
                .catalog
                .versions
                .iter()
                .filter(|v| {
                    if v.url.is_none() && (v.id.starts_with("fabric-loader-") || v.id.contains("-forge-") || v.id.contains("-OptiFine_")) {
                        return false;
                    }
                    if self.filter_installed_only && !v.installed { return false; }
                    let type_ok = match v.version_type.as_str() {
                        "release" => self.state.settings.show_releases,
                        "snapshot" => self.state.settings.show_snapshots,
                        "old_beta" | "old_alpha" => self.state.settings.show_historical,
                        _ => true,
                    };
                    if !type_ok && !self.filter_installed_only { return false; }
                    if !q.is_empty() && !v.id.to_lowercase().contains(&q) { return false; }
                    true
                })
                .cloned()
                .collect();

            let total_matches = filtered.len();
            let visible_slice = &filtered[..filtered.len().min(self.visible_limit)];
            let profiles_snap = self.state.installations.clone();

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if !profiles_snap.is_empty() {
                    ui.label(RichText::new(s.my_installs_packs).font(FontId::new(12.0, FontFamily::Name("bold".into()))).color(pal().accent_text));
                    ui.add_space(6.0);

                    for prof in profiles_snap {
                        let is_sel = self.state.settings.selected_profile_id.as_deref() == Some(prof.id.as_str());
                        let is_inst = self.find_installed_loader_version(&prof.mc_version, prof.loader).is_some();
                        let custom_dir = prof.custom_game_dir.as_ref().map(PathBuf::from);

                        Frame::new().fill(if is_sel { pal().bg_active_nav } else { pal().bg_panel }).stroke(Stroke::new(if is_sel { 1.5_f32 } else { 1.0_f32 }, if is_sel { VYNX_GREEN } else { pal().border_line })).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let icon_rect = ui.allocate_space(Vec2::splat(30.0)).1;
                                draw_loader_block(ui.painter(), icon_rect, prof.loader);
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&prof.name).font(FontId::new(13.5, FontFamily::Name("bold".into()))).color(pal().text_main));
                                        square_tag(ui, &prof.mc_version, pal().text_sub);
                                        square_tag(ui, prof.loader.label(), pal().accent_text);
                                        if is_inst { square_tag(ui, "READY", pal().accent_text); }
                                    });
                                    if let Some(ref d) = prof.custom_game_dir {
                                        ui.label(RichText::new(d).font(FontId::monospace(10.5)).color(pal().text_muted));
                                    }
                                });

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if boxy_small_button(ui, s.remove, false).clicked() && !is_running && !is_downloading {
                                        self.confirm_delete_profile = Some(prof.id.clone());
                                    }
                                    if boxy_small_button(ui, if is_inst { s.play } else { s.install_and_play }, true).clicked() && !is_running && !is_downloading {
                                        self.state.settings.selected_profile_id = Some(prof.id.clone());
                                        self.state.settings.selected_version = Some(prof.mc_version.clone());
                                        self.state.settings.selected_loader = Some(prof.loader);
                                        save_state(&self.state);
                                        self.request_play_with_loader(prof.mc_version.clone(), prof.loader, Some(prof.id.clone()), custom_dir, ctx);
                                    }
                                    if !is_sel && boxy_small_button(ui, s.select, false).clicked() {
                                        self.state.settings.selected_profile_id = Some(prof.id.clone());
                                        self.state.settings.selected_version = Some(prof.mc_version.clone());
                                        self.state.settings.selected_loader = Some(prof.loader);
                                        save_state(&self.state);
                                        self.refresh_installed_mods();
                                    }
                                });
                            });
                        });
                        ui.add_space(5.0);
                    }
                    ui.add_space(12.0);
                }

                ui.label(RichText::new(s.releases_snapshots).font(FontId::new(11.5, FontFamily::Name("bold".into()))).color(pal().text_muted));
                ui.add_space(6.0);

                for v in visible_slice {
                    let row_loader = *self.row_loader_choices.get(&v.id).unwrap_or(&ModLoader::Vanilla);
                    let is_selected = self.state.settings.selected_profile_id.is_none() && self.state.settings.selected_version.as_deref() == Some(v.id.as_str()) && self.active_loader() == row_loader;
                    let loader_installed = self.find_installed_loader_version(&v.id, row_loader).is_some();

                    Frame::new().fill(if is_selected { pal().bg_active_nav } else { pal().bg_panel }).stroke(Stroke::new(1.0_f32, if is_selected { VYNX_GREEN } else { pal().border_dark })).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let icon_rect = ui.allocate_space(Vec2::splat(30.0)).1;
                            match v.version_type.as_str() {
                                "snapshot" => draw_snapshot_block(ui.painter(), icon_rect),
                                "old_beta" | "old_alpha" => draw_historical_block(ui.painter(), icon_rect),
                                _ => draw_loader_block(ui.painter(), icon_rect, row_loader),
                            }
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&v.id).font(FontId::monospace(13.5)).strong().color(pal().text_main));
                                    square_tag(ui, version_type_label(&v.version_type), if v.version_type == "snapshot" { WARN_AMBER } else if v.version_type == "release" { pal().accent_text } else { pal().text_sub });
                                    if v.is_latest_release { square_tag(ui, "LATEST", pal().accent_text); }
                                    if loader_installed { square_tag(ui, "INSTALLED", pal().accent_text); }
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    let date = v.release_time.get(..10).unwrap_or("—");
                                    ui.label(RichText::new(date).size(11.0).color(pal().text_muted));
                                    ui.add_space(6.0);
                                    for loader in ModLoader::all() {
                                        if loader != ModLoader::Vanilla && self.loaders.loaded && !self.loaders.supports(&v.id, loader) {
                                            continue;
                                        }
                                        if boxy_tiny_button(ui, loader.short_tag(), row_loader == loader).clicked() {
                                            self.row_loader_choices.insert(v.id.clone(), loader);
                                        }
                                    }
                                });
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if loader_installed {
                                    if row_loader == ModLoader::Vanilla && boxy_small_button(ui, s.delete, false).clicked() && !is_running && !is_downloading {
                                        self.confirm_delete_version = Some(v.id.clone());
                                    }
                                    if boxy_small_button(ui, s.play, true).clicked() && !is_running && !is_downloading {
                                        self.state.settings.selected_profile_id = None;
                                        self.state.settings.selected_version = Some(v.id.clone());
                                        self.state.settings.selected_loader = Some(row_loader);
                                        save_state(&self.state);
                                        self.request_play_with_loader(v.id.clone(), row_loader, None, None, ctx);
                                    }
                                    if !is_selected && boxy_small_button(ui, s.select, false).clicked() {
                                        self.state.settings.selected_profile_id = None;
                                        self.state.settings.selected_version = Some(v.id.clone());
                                        self.state.settings.selected_loader = Some(row_loader);
                                        save_state(&self.state);
                                    }
                                } else {
                                    if boxy_small_button(ui, s.install, true).clicked() && !is_downloading {
                                        self.state.settings.selected_profile_id = None;
                                        self.state.settings.selected_version = Some(v.id.clone());
                                        self.state.settings.selected_loader = Some(row_loader);
                                        save_state(&self.state);
                                        self.trigger_install_with_loader(v.id.clone(), row_loader, None, None, ctx);
                                    }
                                    if !is_selected && boxy_small_button(ui, s.select, false).clicked() {
                                        self.state.settings.selected_profile_id = None;
                                        self.state.settings.selected_version = Some(v.id.clone());
                                        self.state.settings.selected_loader = Some(row_loader);
                                        save_state(&self.state);
                                    }
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} / {}", visible_slice.len(), total_matches)).color(pal().text_muted).size(11.5));
                    if visible_slice.len() < total_matches {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if boxy_small_button(ui, s.load_more, false).clicked() { self.visible_limit += 100; }
                        });
                    }
                });
                ui.add_space(16.0);
            });
        });
    }

    fn render_accounts_tab(&mut self, ui: &mut Ui) {
        let s = strings(self.state.settings.language);
        Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
            // Fixed page_header with explicit button width reservation -> ZERO overlap!
            page_header(ui, s.acc_title, s.acc_sub, 250.0, |ui| {
                if boxy_medium_button(ui, s.add_offline_alt, true).clicked() {
                    self.rename_alt_id = None;
                    self.alt_input.clear();
                    self.alt_error = None;
                    self.add_alt_open = true;
                }
                if boxy_medium_button(ui, s.sign_in_ms_short, false).clicked() {
                    self.ms_modal_open = true;
                    self.ms_error = None;
                }
            });

            ui.add_space(12.0);

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let accounts_snap = self.state.accounts.clone();
                let active_id = self.state.active_account_id.clone();

                for acc in accounts_snap {
                    let is_active = active_id.as_deref() == Some(acc.id.as_str());
                    let is_msa = acc.account_type == AccountType::Microsoft;

                    Frame::new().fill(if is_active { pal().bg_active_nav } else { pal().bg_panel }).stroke(Stroke::new(if is_active { 1.5_f32 } else { 1.0_f32 }, if is_active { VYNX_GREEN } else { pal().border_line })).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let av_rect = ui.allocate_space(Vec2::splat(40.0)).1;
                            draw_account_avatar(ui.painter(), av_rect, Some(&acc), self.head_textures.get(&acc.id));
                            ui.add_space(8.0);

                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&acc.username).font(FontId::new(14.5, FontFamily::Name("bold".into()))).color(pal().text_main));
                                    square_tag(ui, if is_msa { "MICROSOFT" } else { "OFFLINE ALT" }, if is_msa { pal().accent_text } else { WARN_AMBER });
                                    if !is_msa && acc.skin_path.is_some() { square_tag(ui, s.custom_skin_tag, pal().accent_text); }
                                    if is_active { square_tag(ui, s.active, pal().accent_text); }
                                });
                                ui.label(RichText::new(&acc.uuid).font(FontId::monospace(11.0)).color(pal().text_muted));
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if boxy_small_button(ui, s.remove, false).clicked() {
                                    self.confirm_remove_account = Some(acc.id.clone());
                                }
                                if !is_msa {
                                    if boxy_small_button(ui, s.rename, false).clicked() {
                                        self.rename_alt_id = Some(acc.id.clone());
                                        self.alt_input = acc.username.clone();
                                        self.alt_error = None;
                                        self.add_alt_open = true;
                                    }
                                    if boxy_small_button(ui, s.skin_edit, true).clicked() {
                                        self.skin_editor.open_for(acc.id.clone(), acc.username.clone(), acc.skin_path.as_deref(), acc.skin_slim);
                                    }
                                }
                                if !is_active && boxy_small_button(ui, s.use_account, true).clicked() {
                                    self.state.active_account_id = Some(acc.id.clone());
                                    save_state(&self.state);
                                }
                            });
                        });
                    });
                    ui.add_space(6.0);
                }
            });
        });
    }

    fn render_logs_tab(&mut self, ui: &mut Ui) {
        let s = strings(self.state.settings.language);
        Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
            page_header(ui, s.logs_title, s.logs_sub, 180.0, |ui| {
                if boxy_small_button(ui, s.clear, false).clicked() { self.logs.clear(); }
                if boxy_small_button(ui, s.copy, false).clicked() {
                    let dump = self.logs.iter().map(|l| format!("[{}] [{:?}] {}", l.time, l.level, l.text)).collect::<Vec<_>>().join("\n");
                    ui.ctx().copy_text(dump);
                    self.show_toast("Copied!", false);
                }
            });

            ui.add_space(10.0);

            Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    for (f, lbl) in [(LogFilter::All, s.all), (LogFilter::Launcher, "Vynx"), (LogFilter::Info, "Info"), (LogFilter::Warn, "Warn"), (LogFilter::Error, "Error")] {
                        if boxy_small_button(ui, lbl, self.log_filter == f).clicked() { self.log_filter = f; }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.checkbox(&mut self.auto_scroll_logs, s.auto_scroll);
                    });
                });
            });

            ui.add_space(8.0);

            let box_h = (ui.available_height() - 16.0).max(180.0);
            let box_w = ui.available_width();

            Frame::new().fill(pal().bg_inset).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_min_size(Vec2::new(box_w - 28.0, box_h - 20.0));
                ui.set_max_size(Vec2::new(box_w - 28.0, box_h - 20.0));
                let wrap_w = (box_w - 48.0).max(200.0);

                egui::ScrollArea::vertical()
                    .id_salt("vynx_console_scroll")
                    .max_height(box_h - 20.0)
                    .stick_to_bottom(self.auto_scroll_logs)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(wrap_w);
                        for entry in &self.logs {
                            let pass = match self.log_filter {
                                LogFilter::All => true,
                                LogFilter::Launcher => entry.level == LogLevel::Launcher,
                                LogFilter::Info => entry.level == LogLevel::Info,
                                LogFilter::Warn => entry.level == LogLevel::Warn,
                                LogFilter::Error => entry.level == LogLevel::Error,
                            };
                            if !pass { continue; }
                            let (tag, col) = match entry.level {
                                LogLevel::Launcher => ("[VYNX] ", pal().accent_text),
                                LogLevel::Info => ("[INFO] ", pal().text_sub),
                                LogLevel::Warn => ("[WARN] ", WARN_AMBER),
                                LogLevel::Error => ("[ERR]  ", ERR_RED),
                            };
                            let mut job = LayoutJob::default();
                            job.wrap.max_width = wrap_w;
                            job.append(&format!("{} ", entry.time), 0.0, TextFormat { font_id: FontId::monospace(11.5), color: pal().text_muted, ..Default::default() });
                            job.append(tag, 0.0, TextFormat { font_id: FontId::monospace(11.5), color: col, ..Default::default() });
                            job.append(&entry.text, 0.0, TextFormat { font_id: FontId::monospace(11.5), color: if entry.level == LogLevel::Info { pal().text_main } else { col }, ..Default::default() });
                            ui.add(egui::Label::new(job).wrap());
                        }
                    });
            });
        });
    }

    fn render_settings_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        let mut changed = false;
        let mut dir_changed = false;

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(24, 6)).show(ui, |ui| {
                ui.set_max_width(780.0);

                page_header(ui, s.settings_title, s.settings_sub, 10.0, |_| {});
                ui.add_space(12.0);

                // Language Card (English / Tiếng Việt / 中文)
                settings_card(ui, s.language_card, |ui| {
                    ui.label(RichText::new(s.language_desc).size(12.0).color(pal().text_muted));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if boxy_small_button(ui, "English", self.state.settings.language == Language::En).clicked() {
                            self.state.settings.language = Language::En;
                            changed = true;
                        }
                        if boxy_small_button(ui, "Tiếng Việt", self.state.settings.language == Language::Vi).clicked() {
                            self.state.settings.language = Language::Vi;
                            changed = true;
                        }
                        if boxy_small_button(ui, "中文", self.state.settings.language == Language::Zh).clicked() {
                            self.state.settings.language = Language::Zh;
                            changed = true;
                        }
                    });
                });

                ui.add_space(10.0);

                // Launcher Theme Card (3 Themes!)
                let is_vi = self.state.settings.language == Language::Vi;
                settings_card(ui, if is_vi { "CHỦ ĐỀ MÀU LAUNCHER" } else { "LAUNCHER COLOR THEME" }, |ui| {
                    ui.label(RichText::new(if is_vi {
                        "Chọn bảng màu cho toàn bộ giao diện Vynx Client."
                    } else {
                        "Switch the color theme across the entire Vynx Client launcher."
                    }).size(12.0).color(pal().text_muted));
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let themes = [
                            (LauncherTheme::ForestGreen, if is_vi { "Xanh lá đậm (Mặc định)" } else { "Forest Green (Default)" }),
                            (LauncherTheme::ObsidianGreen, if is_vi { "Đen / Xanh lá" } else { "Black / Green" }),
                            (LauncherTheme::LightGreen, if is_vi { "Trắng / Xanh lá" } else { "White / Green" }),
                        ];
                        for (t, lbl) in themes {
                            if boxy_small_button(ui, lbl, self.state.settings.launcher_theme == t).clicked() {
                                self.state.settings.launcher_theme = t;
                                set_active_theme(t);
                                apply_vynx_green_style(ctx);
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    if ui.checkbox(
                        &mut self.state.settings.auto_hide_on_launch,
                        if is_vi {
                            "Tự ẩn launcher khi Minecraft đang chạy (tự mở lại khi thoát hoặc crash)"
                        } else {
                            "Auto-hide launcher while Minecraft is running (reopens on exit or crash)"
                        },
                    ).changed() {
                        changed = true;
                    }
                });

                ui.add_space(10.0);

                // Support Dev.Ivyn Card (Buy Me a Coffee + MoMo!)
                settings_card(ui, if is_vi { "ỦNG HỘ TÁC GIẢ — VYNX CLIENT BY IVYN" } else { "SUPPORT DEV.IVYN" }, |ui| {
                    ui.label(RichText::new(if is_vi {
                        "Vynx Client được phát triển bởi Ivyn. Nếu bạn thích launcher này, hãy ủng hộ mình một ly cà phê nhé!"
                    } else {
                        "Vynx Client is crafted by Ivyn. If you enjoy using it, consider supporting development!"
                    }).size(12.0).color(pal().text_sub));
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if boxy_medium_button(ui, "☕ Buy Me a Coffee (Ko-fi)", true).clicked() {
                            let _ = open::that("https://ko-fi.com/devivyn");
                        }
                        if ui.add(
                            egui::Button::new(RichText::new("💜 Ủng hộ qua MoMo").size(12.5).strong().color(Color32::WHITE))
                                .fill(Color32::from_rgb(165, 0, 100))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(216, 45, 139)))
                                .corner_radius(CornerRadius::ZERO)
                                .min_size(Vec2::new(0.0, 34.0)),
                        ).clicked() {
                            let _ = open::that("https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8");
                        }
                    });
                });

                ui.add_space(10.0);

                settings_card(ui, s.ingame_ui_card, |ui| {
                    ui.label(RichText::new(s.ingame_ui_desc).size(12.0).color(pal().text_muted));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let mode_path = PathBuf::from(&self.state.settings.game_dir).join("vynx_ui_mode.txt");
                        if boxy_small_button(ui, s.ask_on_launch, self.state.settings.in_game_theme == InGameTheme::Ask).clicked() {
                            self.state.settings.in_game_theme = InGameTheme::Ask;
                            let _ = std::fs::remove_file(&mode_path);
                            changed = true;
                        }
                        if boxy_small_button(ui, s.vynx_ui, self.state.settings.in_game_theme == InGameTheme::Vynx).clicked() {
                            self.state.settings.in_game_theme = InGameTheme::Vynx;
                            let _ = std::fs::write(&mode_path, "vynx");
                            changed = true;
                        }
                        if boxy_small_button(ui, s.mc_original, self.state.settings.in_game_theme == InGameTheme::Vanilla).clicked() {
                            self.state.settings.in_game_theme = InGameTheme::Vanilla;
                            let _ = std::fs::write(&mode_path, "vanilla");
                            changed = true;
                        }
                    });
                });

                ui.add_space(10.0);

                settings_card(ui, s.game_dir_card, |ui| {
                    ui.horizontal(|ui| {
                        let te = egui::TextEdit::singleline(&mut self.state.settings.game_dir).desired_width(400.0).font(FontId::monospace(12.0));
                        if ui.add(te).changed() { changed = true; dir_changed = true; }
                        if boxy_small_button(ui, s.browse, false).clicked() {
                            if let Some(folder) = rfd::FileDialog::new().set_directory(&self.state.settings.game_dir).pick_folder() {
                                self.state.settings.game_dir = folder.to_string_lossy().to_string();
                                changed = true; dir_changed = true;
                            }
                        }
                        if boxy_small_button(ui, ".minecraft", false).clicked() {
                            self.state.settings.game_dir = default_minecraft_dir().to_string_lossy().to_string();
                            changed = true; dir_changed = true;
                        }
                        if boxy_small_button(ui, s.open, false).clicked() {
                            let p = PathBuf::from(&self.state.settings.game_dir);
                            let _ = std::fs::create_dir_all(&p);
                            let _ = open::that(&p);
                        }
                    });
                });

                ui.add_space(10.0);

                settings_card(ui, s.mem_display_card, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(s.max_ram);
                        if ui.add(egui::Slider::new(&mut self.state.settings.max_ram_mb, 512..=16384).step_by(256.0)).changed() {
                            if self.state.settings.min_ram_mb > self.state.settings.max_ram_mb {
                                self.state.settings.min_ram_mb = self.state.settings.max_ram_mb;
                            }
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(s.min_ram);
                        let cap = self.state.settings.max_ram_mb.max(512);
                        if ui.add(egui::Slider::new(&mut self.state.settings.min_ram_mb, 512..=cap).step_by(256.0)).changed() { changed = true; }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(s.resolution);
                        if ui.add(egui::DragValue::new(&mut self.state.settings.width).range(640..=3840)).changed() { changed = true; }
                        ui.label("x");
                        if ui.add(egui::DragValue::new(&mut self.state.settings.height).range(480..=2160)).changed() { changed = true; }
                        ui.add_space(14.0);
                        if ui.checkbox(&mut self.state.settings.fullscreen, s.fullscreen).changed() { changed = true; }
                    });
                });

                ui.add_space(10.0);

                settings_card(ui, s.java_card, |ui| {
                    ui.horizontal(|ui| {
                        if boxy_small_button(ui, s.auto_mojang, self.state.settings.java_mode == "auto").clicked() {
                            self.state.settings.java_mode = "auto".to_string();
                            changed = true;
                        }
                        if boxy_small_button(ui, s.custom_java, self.state.settings.java_mode == "custom").clicked() {
                            self.state.settings.java_mode = "custom".to_string();
                            changed = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if boxy_small_button(ui, s.detect_java, false).clicked() { self.trigger_detect_javas(ctx); }
                        });
                    });

                    if self.state.settings.java_mode == "custom" {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let te = egui::TextEdit::singleline(&mut self.state.settings.custom_java_path).desired_width(480.0).font(FontId::monospace(12.0));
                            if ui.add(te).changed() { changed = true; }
                            if boxy_small_button(ui, s.browse, false).clicked() {
                                if let Some(f) = rfd::FileDialog::new().add_filter("Java Executable", &["exe"]).pick_file() {
                                    self.state.settings.custom_java_path = f.to_string_lossy().to_string();
                                    changed = true;
                                }
                            }
                        });
                        if !self.detected_javas.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                for j in &self.detected_javas {
                                    if boxy_small_button(ui, &format!("Java {}", j.version), false).clicked() {
                                        self.state.settings.custom_java_path = j.path.clone();
                                        changed = true;
                                    }
                                }
                            });
                        }
                    }

                    ui.add_space(8.0);
                    ui.label(RichText::new(s.jvm_args).size(12.0).color(pal().text_muted));
                    if ui.add(egui::TextEdit::singleline(&mut self.state.settings.jvm_args).desired_width(ui.available_width()).font(FontId::monospace(12.0))).changed() {
                        changed = true;
                    }
                });
                ui.add_space(16.0);
            });
        });

        if changed {
            save_state(&self.state);
            if dir_changed {
                self.trigger_catalog_refresh(ctx);
                self.refresh_installed_mods();
            }
        }
    }

    fn render_mod_detail_modal(&mut self, ctx: &egui::Context) {
        let Some(item) = self.mod_detail_item.clone() else { return; };
        let s = strings(self.state.settings.language);
        let is_cf = item.source == ModSource::CurseForge;
        let busy = self.mods_busy_id.is_some() || self.download_progress.is_some();
        let mut close = false;
        let mut do_install = false;
        let mut fetch_url_needed: Option<String> = None;

        egui::Window::new(&item.title)
            .id(egui::Id::new("vynx_mod_detail_win"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(690.0, 520.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, VYNX_GREEN)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                // Header row: icon + title + source badge + Install & Open Web buttons
                ui.horizontal(|ui| {
                    let ico_r = ui.allocate_space(Vec2::splat(52.0)).1;
                    ui.painter().rect_filled(ico_r, CornerRadius::ZERO, pal().bg_inset);
                    if let Some(tex) = self.mod_icon_textures.get(&item.project_id) {
                        ui.painter().image(tex.id(), ico_r.shrink(1.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    ui.painter().rect_stroke(ico_r, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_bright), StrokeKind::Inside);
                    ui.add_space(10.0);

                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            square_tag(ui, if is_cf { "CURSEFORGE" } else { "MODRINTH" }, if is_cf { Color32::from_rgb(241, 100, 54) } else { pal().accent_text });
                            square_tag(ui, &format_downloads(item.downloads), pal().accent_text);
                            if let Some(ref d) = self.mod_detail_data {
                                if d.followers > 0 {
                                    square_tag(ui, &format!("★ {}", d.followers), WARN_AMBER);
                                }
                            }
                        });
                        ui.add_space(3.0);
                        ui.label(RichText::new(format!("by {}", item.author)).size(12.0).color(pal().text_muted));
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_small_button(ui, s.close, false).clicked() { close = true; }
                        if boxy_small_button(ui, "Web", false).clicked() {
                            let _ = open::that(&item.web_url);
                        }
                        let btn_lbl = if busy { "..." } else if item.content_type == ContentType::Modpack { s.install_pack } else { s.install };
                        if boxy_small_button(ui, btn_lbl, true).clicked() && !busy {
                            do_install = true;
                        }
                    });
                });

                ui.add_space(10.0);

                // Gallery Carousel Section (multiple real screenshots!)
                let gallery_urls: Vec<String> = self
                    .mod_detail_data
                    .as_ref()
                    .map(|d| d.gallery_urls.clone())
                    .filter(|g| !g.is_empty())
                    .unwrap_or_else(|| item.gallery_urls.clone());

                if !gallery_urls.is_empty() {
                    let count = gallery_urls.len();
                    if self.mod_detail_gallery_idx >= count {
                        self.mod_detail_gallery_idx = 0;
                    }
                    let cur_url = gallery_urls[self.mod_detail_gallery_idx].clone();
                    if !self.mod_gallery_textures.contains_key(&cur_url) {
                        fetch_url_needed = Some(cur_url.clone());
                    }

                    Frame::new()
                        .fill(pal().bg_inset)
                        .stroke(Stroke::new(1.0_f32, pal().border_line))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            let gal_w = ui.available_width();
                            let gal_h = 225.0;
                            let gal_rect = ui.allocate_space(Vec2::new(gal_w, gal_h)).1;
                            ui.painter().rect_filled(gal_rect, CornerRadius::ZERO, pal().bg_inset);
                            if let Some(tex) = self.mod_gallery_textures.get(&cur_url) {
                                let sz = tex.size_vec2();
                                let scale = (gal_w / sz.x.max(1.0)).min(gal_h / sz.y.max(1.0));
                                let draw_sz = sz * scale;
                                let draw_r = Rect::from_center_size(gal_rect.center(), draw_sz);
                                ui.painter().image(tex.id(), draw_r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                            } else {
                                ui.painter().text(gal_rect.center(), Align2::CENTER_CENTER, "Loading screenshot...", FontId::proportional(13.0), pal().text_muted);
                            }

                            if count > 1 {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if boxy_tiny_button(ui, "< Prev", false).clicked() {
                                        self.mod_detail_gallery_idx = if self.mod_detail_gallery_idx == 0 { count - 1 } else { self.mod_detail_gallery_idx - 1 };
                                    }
                                    ui.label(RichText::new(format!("Screenshot {} / {}", self.mod_detail_gallery_idx + 1, count)).font(FontId::monospace(11.0)).color(pal().text_sub));
                                    if boxy_tiny_button(ui, "Next >", false).clicked() {
                                        self.mod_detail_gallery_idx = (self.mod_detail_gallery_idx + 1) % count;
                                    }
                                });
                            }
                        });
                    ui.add_space(8.0);
                }

                // Supported versions & loaders tags
                if let Some(ref d) = self.mod_detail_data {
                    if !d.loaders.is_empty() || !d.game_versions.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for l in &d.loaders {
                                square_tag(ui, &l.to_uppercase(), pal().accent_text);
                            }
                            for gv in d.game_versions.iter().take(8) {
                                square_tag(ui, gv, pal().text_sub);
                            }
                        });
                        ui.add_space(6.0);
                    }
                }

                // Scrollable Description / Body
                Frame::new()
                    .fill(pal().bg_card)
                    .stroke(Stroke::new(1.0_f32, pal().border_line))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical().id_salt("mod_detail_body_scroll").auto_shrink([false, false]).show(ui, |ui| {
                            if self.mod_detail_loading {
                                ui.label(RichText::new("Loading full details...").color(pal().accent_text));
                                ui.add_space(4.0);
                            }
                            let text = self
                                .mod_detail_data
                                .as_ref()
                                .map(|d| d.body.as_str())
                                .unwrap_or(&item.description);
                            // Strip noisy markdown image links cleanly for readability
                            let clean: String = text
                                .lines()
                                .filter(|ln| !ln.trim_start().starts_with("![") && !ln.trim_start().starts_with("<img"))
                                .take(80)
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.add(egui::Label::new(RichText::new(if clean.trim().is_empty() { &item.description } else { &clean }).size(12.0).color(pal().text_main)).wrap());
                        });
                    });
            });

        if let Some(u) = fetch_url_needed {
            self.request_gallery_image(&u, ctx);
        }
        if do_install {
            self.trigger_install_mod(item, ctx);
        }
        if close {
            self.mod_detail_item = None;
            self.mod_detail_data = None;
        }
    }

    fn render_crash_handler_modal(&mut self, ctx: &egui::Context) {
        let Some(report) = self.crash_report.clone() else { return; };
        let is_vi = self.state.settings.language == Language::Vi;
        let mut close = false;
        let mut open_settings = false;
        let mut relaunch = false;

        egui::Window::new(if is_vi { "VYNX CRASH HANDLER — MINECRAFT BỊ CRASH" } else { "VYNX CRASH HANDLER — MINECRAFT CRASHED" })
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(660.0, 440.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, ERR_RED)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    square_tag(ui, &format!("EXIT {}", report.exit_code), ERR_RED);
                    square_tag(ui, &report.version_id, pal().accent_text);
                    ui.label(
                        RichText::new(if is_vi {
                            "Minecraft đã đóng đột ngột!"
                        } else {
                            "Minecraft terminated unexpectedly!"
                        })
                        .font(FontId::new(14.0, FontFamily::Name("bold".into())))
                        .color(ERR_RED),
                    );
                });

                ui.add_space(10.0);

                // Smart Diagnosis Box (TLauncher-style helpful fix box!)
                Frame::new()
                    .fill(pal().bg_card)
                    .stroke(Stroke::new(1.5_f32, WARN_AMBER))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&report.diagnosis_title).font(FontId::new(13.0, FontFamily::Name("bold".into()))).color(WARN_AMBER));
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(RichText::new(&report.diagnosis_hint).size(12.0).color(pal().text_main)).wrap());
                    });

                ui.add_space(10.0);

                // Scrollable Crash Report / Log box
                Frame::new()
                    .fill(pal().bg_inset)
                    .stroke(Stroke::new(1.0_f32, pal().border_line))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        let wrap_w = (ui.available_width() - 16.0).max(200.0);
                        egui::ScrollArea::vertical()
                            .id_salt("crash_log_scroll")
                            .max_height(215.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let mut job = LayoutJob::default();
                                job.wrap.max_width = wrap_w;
                                job.append(
                                    &report.report_text,
                                    0.0,
                                    TextFormat {
                                        font_id: FontId::monospace(11.0),
                                        color: pal().text_sub,
                                        ..Default::default()
                                    },
                                );
                                ui.add(egui::Label::new(job).wrap());
                            });
                    });

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if boxy_small_button(ui, if is_vi { "Thử chạy lại" } else { "Relaunch" }, true).clicked() {
                        relaunch = true;
                        close = true;
                    }
                    if boxy_small_button(ui, if is_vi { "Sao chép Crash Log" } else { "Copy Crash Log" }, false).clicked() {
                        ctx.copy_text(report.report_text.clone());
                        self.show_toast(if is_vi { "Đã sao chép crash log!" } else { "Copied crash log!" }, false);
                    }
                    if boxy_small_button(ui, if is_vi { "Mở crash-reports" } else { "Open crash-reports" }, false).clicked() {
                        let _ = std::fs::create_dir_all(&report.crash_dir);
                        let _ = open::that(&report.crash_dir);
                    }
                    if boxy_small_button(ui, if is_vi { "Cài đặt RAM/Java" } else { "RAM / Java Settings" }, false).clicked() {
                        open_settings = true;
                        close = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_small_button(ui, if is_vi { "Đóng" } else { "Close" }, false).clicked() {
                            close = true;
                        }
                    });
                });
            });

        if close {
            self.crash_report = None;
        }
        if open_settings {
            self.tab = Tab::Settings;
        }
        if relaunch {
            if let Some(req) = self.last_launch_req.clone() {
                self.request_play_with_loader(req.mc_version, req.loader, req.profile_id, req.custom_instance_dir, ctx);
            }
        }
    }

    fn render_theme_choice_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.theme_prompt_pending.clone() else { return; };
        let s = strings(self.state.settings.language);
        let mut picked: Option<InGameTheme> = None;
        let mut cancel = false;

        egui::Window::new(s.choose_ui_title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(560.0, 320.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, VYNX_GREEN)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.label(RichText::new(s.choose_ui_desc).size(13.0).color(pal().text_sub));
                ui.add_space(12.0);

                ui.columns(2, |cols| {
                    let r1 = cols[0].allocate_space(Vec2::new(cols[0].available_width(), 182.0)).1;
                    let resp1 = cols[0].interact(r1, cols[0].id().with("pick_vynx_ui"), Sense::click());
                    let p1 = cols[0].painter();
                    p1.rect_filled(r1, CornerRadius::ZERO, pal().bg_hero_sky);
                    p1.rect_stroke(r1, CornerRadius::ZERO, Stroke::new(if resp1.hovered() { 2.5_f32 } else { 1.5_f32 }, VYNX_GREEN), StrokeKind::Inside);

                    let preview1 = Rect::from_min_max(r1.min + Vec2::new(10.0, 10.0), Pos2::new(r1.right() - 10.0, r1.bottom() - 48.0));
                    p1.rect_filled(preview1, CornerRadius::ZERO, Color32::from_rgb(18, 34, 15));
                    p1.rect_stroke(preview1, CornerRadius::ZERO, Stroke::new(2.0_f32, VYNX_GREEN), StrokeKind::Inside);
                    p1.text(Pos2::new(preview1.center().x, preview1.top() + 18.0), Align2::CENTER_CENTER, "MINECRAFT", FontId::new(14.0, FontFamily::Name("bold".into())), pal().text_main);
                    for i in 0..3 {
                        let by = preview1.bottom() - 62.0 + i as f32 * 19.0;
                        let br = Rect::from_min_size(Pos2::new(preview1.left() + 10.0, by), Vec2::new(102.0, 15.0));
                        p1.rect_filled(br, CornerRadius::ZERO, Color32::from_rgb(10, 24, 9));
                        p1.rect_stroke(br, CornerRadius::ZERO, Stroke::new(1.5_f32, VYNX_GREEN), StrokeKind::Inside);
                        let lbl = ["SINGLEPLAYER", "MULTIPLAYER", "OPTIONS"][i];
                        p1.text(br.center(), Align2::CENTER_CENTER, lbl, FontId::proportional(8.5), pal().accent_text);
                    }
                    p1.text(Pos2::new(r1.center().x, r1.bottom() - 30.0), Align2::CENTER_CENTER, s.vynx_ui, FontId::new(14.0, FontFamily::Name("bold".into())), pal().accent_text);
                    p1.text(Pos2::new(r1.center().x, r1.bottom() - 13.0), Align2::CENTER_CENTER, s.vynx_ui_sub, FontId::proportional(11.0), pal().text_muted);
                    if resp1.clicked() { picked = Some(InGameTheme::Vynx); }

                    let r2 = cols[1].allocate_space(Vec2::new(cols[1].available_width(), 182.0)).1;
                    let resp2 = cols[1].interact(r2, cols[1].id().with("pick_vanilla_ui"), Sense::click());
                    let p2 = cols[1].painter();
                    p2.rect_filled(r2, CornerRadius::ZERO, pal().bg_inset);
                    p2.rect_stroke(r2, CornerRadius::ZERO, Stroke::new(if resp2.hovered() { 2.0_f32 } else { 1.0_f32 }, if resp2.hovered() { pal().text_sub } else { pal().border_line }), StrokeKind::Inside);

                    let preview2 = Rect::from_min_max(r2.min + Vec2::new(10.0, 10.0), Pos2::new(r2.right() - 10.0, r2.bottom() - 48.0));
                    p2.rect_filled(preview2, CornerRadius::ZERO, Color32::from_rgb(38, 44, 52));
                    p2.text(Pos2::new(preview2.center().x, preview2.top() + 18.0), Align2::CENTER_CENTER, "MINECRAFT", FontId::new(14.0, FontFamily::Name("bold".into())), pal().text_main);
                    for i in 0..3 {
                        let by = preview2.bottom() - 62.0 + i as f32 * 19.0;
                        let br = Rect::from_center_size(Pos2::new(preview2.center().x, by + 7.5), Vec2::new(112.0, 15.0));
                        p2.rect_filled(br, CornerRadius::ZERO, Color32::from_rgb(108, 108, 108));
                        p2.rect_stroke(br, CornerRadius::ZERO, Stroke::new(1.0_f32, Color32::from_rgb(24, 24, 24)), StrokeKind::Inside);
                        let lbl = ["Singleplayer", "Multiplayer", "Options"][i];
                        p2.text(br.center(), Align2::CENTER_CENTER, lbl, FontId::proportional(8.5), Color32::WHITE);
                    }
                    p2.text(Pos2::new(r2.center().x, r2.bottom() - 30.0), Align2::CENTER_CENTER, s.mc_original, FontId::new(14.0, FontFamily::Name("bold".into())), pal().text_main);
                    p2.text(Pos2::new(r2.center().x, r2.bottom() - 13.0), Align2::CENTER_CENTER, s.mc_orig_sub, FontId::proportional(11.0), pal().text_muted);
                    if resp2.clicked() { picked = Some(InGameTheme::Vanilla); }
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.theme_prompt_remember, s.remember_choice);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_small_button(ui, s.cancel, false).clicked() { cancel = true; }
                    });
                });
            });

        if cancel {
            self.theme_prompt_pending = None;
        } else if let Some(theme) = picked {
            self.theme_prompt_pending = None;
            if self.theme_prompt_remember {
                self.state.settings.in_game_theme = theme;
                save_state(&self.state);
            }
            self.execute_play_with_loader(pending.mc_version, pending.loader, pending.profile_id, pending.custom_instance_dir, theme, ctx);
        }
    }

    fn render_new_installation_modal(&mut self, ctx: &egui::Context) {
        if !self.new_inst_open { return; }
        let s = strings(self.state.settings.language);
        egui::Window::new(s.create_inst_title)
            .collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fixed_size(Vec2::new(500.0, 420.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, VYNX_GREEN)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.label(RichText::new(s.inst_name_lbl).size(11.0).strong().color(pal().text_muted));
                ui.add(egui::TextEdit::singleline(&mut self.new_inst_name).desired_width(ui.available_width()));

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(s.mc_ver_lbl).size(11.0).strong().color(pal().text_muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        vynx_search_box(ui, &mut self.new_inst_ver_search, "Filter...", 150.0);
                        ui.checkbox(&mut self.new_inst_show_snapshots, s.snapshots);
                    });
                });
                ui.add_space(4.0);

                let q = self.new_inst_ver_search.trim().to_lowercase();
                let show_snaps = self.new_inst_show_snapshots;
                let ver_choices: Vec<VersionInfo> = self
                    .catalog
                    .versions
                    .iter()
                    .filter(|v| {
                        v.url.is_some()
                            && (show_snaps || v.version_type == "release")
                            && (q.is_empty() || v.id.to_lowercase().contains(&q))
                    })
                    .take(80)
                    .cloned()
                    .collect();

                Frame::new().fill(pal().bg_inset).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::same(6)).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(125.0).show(ui, |ui| {
                        for v in ver_choices {
                            let sel = self.new_inst_version == v.id;
                            let r_rect = ui.allocate_space(Vec2::new(ui.available_width(), 24.0)).1;
                            let r = ui.interact(r_rect, ui.id().with(("niv", &v.id)), Sense::click());
                            ui.painter().rect_filled(r_rect, CornerRadius::ZERO, if sel { pal().bg_active_nav } else if r.hovered() { pal().bg_hover } else { Color32::TRANSPARENT });
                            ui.painter().text(r_rect.min + Vec2::new(8.0, 4.0), Align2::LEFT_TOP, &v.id, FontId::monospace(12.0), if sel { pal().accent_text } else { pal().text_main });
                            ui.painter().text(Pos2::new(r_rect.right() - 8.0, r_rect.center().y), Align2::RIGHT_CENTER, version_type_label(&v.version_type), FontId::proportional(10.5), if v.version_type == "snapshot" { WARN_AMBER } else { pal().text_muted });
                            if r.clicked() {
                                self.new_inst_version = v.id.clone();
                                if self.loaders.loaded && !self.loaders.supports(&self.new_inst_version, self.new_inst_loader) {
                                    self.new_inst_loader = ModLoader::Vanilla;
                                }
                                self.new_inst_name = format!("{} {}", self.new_inst_version, self.new_inst_loader.label());
                            }
                        }
                    });
                });

                ui.add_space(10.0);
                ui.label(RichText::new(s.loader_lbl).size(11.0).strong().color(pal().text_muted));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for loader in ModLoader::all() {
                        let ok = !self.loaders.loaded || self.loaders.supports(&self.new_inst_version, loader);
                        ui.add_enabled_ui(ok, |ui| {
                            if boxy_small_button(ui, loader.label(), self.new_inst_loader == loader).clicked() {
                                self.new_inst_loader = loader;
                                self.new_inst_name = format!("{} {}", self.new_inst_version, loader.label());
                            }
                        });
                    }
                });

                ui.add_space(10.0);
                ui.checkbox(&mut self.new_inst_separate_dir, s.separate_dir_lbl);

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if boxy_medium_button(ui, s.create, true).clicked() {
                        let ver = self.new_inst_version.trim().to_string();
                        if ver.is_empty() { return; }
                        let name = if self.new_inst_name.trim().is_empty() { format!("{} {}", ver, self.new_inst_loader.label()) } else { self.new_inst_name.trim().to_string() };
                        let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                        let id = format!("prof-{}-{}", slug, Utc::now().timestamp_millis());
                        let custom_dir = if self.new_inst_separate_dir { Some(PathBuf::from(&self.state.settings.game_dir).join("instances").join(&slug).to_string_lossy().to_string()) } else { None };
                        let prof = InstallationProfile { id: id.clone(), name: name.clone(), mc_version: ver.clone(), loader: self.new_inst_loader, resolved_version_id: None, custom_game_dir: custom_dir, created_at: Utc::now().to_rfc3339() };
                        self.state.installations.insert(0, prof);
                        self.state.settings.selected_profile_id = Some(id);
                        self.state.settings.selected_version = Some(ver);
                        self.state.settings.selected_loader = Some(self.new_inst_loader);
                        save_state(&self.state);
                        self.refresh_installed_mods();
                        self.new_inst_open = false;
                        self.show_toast(format!("Created '{}'.", name), false);
                    }
                    if boxy_medium_button(ui, s.cancel, false).clicked() { self.new_inst_open = false; }
                });
            });
    }

    fn render_alt_modal(&mut self, ctx: &egui::Context) {
        if !self.add_alt_open { return; }
        let s = strings(self.state.settings.language);
        let title = if self.rename_alt_id.is_some() { s.rename } else { s.offline_alt_btn };
        egui::Window::new(title)
            .collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fixed_size(Vec2::new(420.0, 175.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, VYNX_GREEN)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.label(RichText::new(s.offline_username_lbl).color(pal().text_sub).size(11.5));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let resp = ui.add(egui::TextEdit::singleline(&mut self.alt_input).hint_text("3-16 chars...").desired_width(275.0).font(FontId::monospace(13.0)));
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) { self.submit_offline_alt(); }
                    if self.rename_alt_id.is_none() && boxy_small_button(ui, "Random", false).clicked() { self.alt_input = random_alt_name(); }
                });
                if let Some(ref err) = self.alt_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(ERR_RED).size(11.5));
                }
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if boxy_small_button(ui, if self.rename_alt_id.is_some() { "OK" } else { "+ Alt" }, true).clicked() { self.submit_offline_alt(); }
                    if boxy_small_button(ui, s.cancel, false).clicked() { self.add_alt_open = false; self.rename_alt_id = None; self.alt_error = None; }
                });
            });
    }

    fn submit_offline_alt(&mut self) {
        if let Some(edit_id) = self.rename_alt_id.clone() {
            match validate_username(&self.alt_input) {
                Ok(clean) => {
                    if self.state.accounts.iter().any(|a| a.account_type == AccountType::Offline && a.id != edit_id && a.username.eq_ignore_ascii_case(&clean)) {
                        self.alt_error = Some(format!("'{}' already exists.", clean));
                        return;
                    }
                    if let Some(acc) = self.state.accounts.iter_mut().find(|a| a.id == edit_id) {
                        acc.username = clean.clone();
                        acc.uuid = create_offline_uuid(&clean);
                    }
                    save_state(&self.state);
                    self.add_alt_open = false; self.rename_alt_id = None; self.alt_error = None;
                    self.show_toast(format!("Renamed to {}.", clean), false);
                }
                Err(e) => self.alt_error = Some(e),
            }
        } else {
            match build_offline_account(&self.alt_input) {
                Ok(acc) => {
                    if self.state.accounts.iter().any(|a| a.account_type == AccountType::Offline && a.username.eq_ignore_ascii_case(&acc.username)) {
                        self.alt_error = Some(format!("'{}' already exists.", acc.username));
                        return;
                    }
                    let name = acc.username.clone();
                    upsert_account(&mut self.state, acc, true);
                    self.add_alt_open = false; self.alt_input.clear(); self.alt_error = None;
                    self.show_toast(format!("Added '{}'.", name), false);
                }
                Err(e) => self.alt_error = Some(e),
            }
        }
    }

    fn render_ms_modal(&mut self, ctx: &egui::Context) {
        if !self.ms_modal_open { return; }
        let s = strings(self.state.settings.language);
        egui::Window::new(s.sign_in_ms)
            .collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fixed_size(Vec2::new(500.0, 270.0))
            .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(2.0_f32, VYNX_GREEN)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.label(RichText::new("1. Open Microsoft login in your browser:").color(pal().text_main).size(12.5).strong());
                ui.add_space(6.0);
                if boxy_medium_button(ui, s.sign_in_ms, true).clicked() { let _ = open::that(microsoft_login_url()); }
                ui.add_space(12.0);
                ui.label(RichText::new("2. Copy the final redirect URL starting with:").color(pal().text_sub).size(12.0));
                ui.label(RichText::new("https://login.live.com/oauth20_desktop.srf?code=...").font(FontId::monospace(11.0)).color(pal().accent_text));
                ui.add_space(6.0);
                ui.add(egui::TextEdit::singleline(&mut self.ms_url_input).hint_text("Paste redirect URL or code...").desired_width(ui.available_width()).font(FontId::monospace(11.5)));
                if let Some(ref err) = self.ms_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(ERR_RED).size(11.5));
                }
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if boxy_small_button(ui, if self.ms_busy { "..." } else { "OK" }, true).clicked() && !self.ms_busy {
                        self.ms_busy = true; self.ms_error = None;
                        let client = self.http.clone(); let input = self.ms_url_input.clone(); let tx = self.tx.clone(); let ctx_c = ctx.clone();
                        self.rt.spawn(async move {
                            let res = complete_microsoft_login(&client, &input).await;
                            let _ = tx.send(BgEvent::MsLoginResult(res));
                            ctx_c.request_repaint();
                        });
                    }
                    if boxy_small_button(ui, s.cancel, false).clicked() && !self.ms_busy { self.ms_modal_open = false; self.ms_error = None; }
                });
            });
    }

    fn render_confirm_modals(&mut self, ctx: &egui::Context) {
        let s = strings(self.state.settings.language);
        if let Some(ver_id) = self.confirm_delete_version.clone() {
            egui::Window::new(s.delete)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(340.0, 118.0))
                .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, ERR_RED)).inner_margin(Margin::same(16)))
                .show(ctx, |ui| {
                    ui.label(RichText::new(format!("{} {}", s.delete, ver_id)).font(FontId::new(14.5, FontFamily::Name("bold".into()))).color(pal().text_main));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Your worlds, saves, and settings will be kept safely.").size(12.0).color(pal().text_sub));
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_danger_button(ui, s.delete).clicked() {
                            let dir = PathBuf::from(&self.state.settings.game_dir);
                            if delete_version(&dir, &ver_id).is_ok() { self.trigger_catalog_refresh(ctx); }
                            self.confirm_delete_version = None;
                        }
                        if boxy_small_button(ui, s.cancel, false).clicked() { self.confirm_delete_version = None; }
                    });
                });
        }

        if let Some(prof_id) = self.confirm_delete_profile.clone() {
            egui::Window::new(s.remove)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(340.0, 118.0))
                .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, ERR_RED)).inner_margin(Margin::same(16)))
                .show(ctx, |ui| {
                    ui.label(RichText::new("Remove Installation?").font(FontId::new(14.5, FontFamily::Name("bold".into()))).color(pal().text_main));
                    ui.add_space(4.0);
                    ui.label(RichText::new("This removes the profile entry from Vynx Client.").size(12.0).color(pal().text_sub));
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_danger_button(ui, s.remove).clicked() {
                            self.state.installations.retain(|p| p.id != prof_id);
                            if self.state.settings.selected_profile_id.as_deref() == Some(&prof_id) { self.state.settings.selected_profile_id = None; }
                            save_state(&self.state);
                            self.confirm_delete_profile = None;
                        }
                        if boxy_small_button(ui, s.cancel, false).clicked() { self.confirm_delete_profile = None; }
                    });
                });
        }

        if let Some(acc_id) = self.confirm_remove_account.clone() {
            egui::Window::new(s.remove)
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(340.0, 118.0))
                .frame(Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.5_f32, ERR_RED)).inner_margin(Margin::same(16)))
                .show(ctx, |ui| {
                    ui.label(RichText::new("Remove Account?").font(FontId::new(14.5, FontFamily::Name("bold".into()))).color(pal().text_main));
                    ui.add_space(4.0);
                    ui.label(RichText::new("You can sign in or add this account again anytime.").size(12.0).color(pal().text_sub));
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if boxy_danger_button(ui, s.remove).clicked() {
                            remove_account(&mut self.state, &acc_id);
                            self.head_textures.remove(&acc_id);
                            self.confirm_remove_account = None;
                        }
                        if boxy_small_button(ui, s.cancel, false).clicked() { self.confirm_remove_account = None; }
                    });
                });
        }
    }
}

// ============================================================================
// Animated Hero Canvas, Big Falcon-Style Stepped V, Smooth Progress Bar
// ============================================================================

/// Draws the EXACT same BIG 12x12 stepped-shaded pixel V used for `vynx.ico`!
fn draw_big_stepped_v(p: &egui::Painter, rect: Rect) {
    const GRID: [&str; 12] = [
        "............",
        ".BBB....MMD.",
        ".BBB....MMD.",
        ".BBB....MDD.",
        ".BBBB..MMDS.",
        "..BBB..MDS..",
        "..BBBBMMDS..",
        "...BBMMDS...",
        "...BBMMD....",
        "....BBMD....",
        "....SSSS....",
        "............",
    ];
    let cell_w = rect.width() / 12.0;
    let cell_h = rect.height() / 12.0;
    for (gy, row) in GRID.iter().enumerate() {
        for (gx, ch) in row.chars().enumerate() {
            let col = match ch {
                'B' => Color32::from_rgb(98, 192, 66),
                'M' => VYNX_GREEN,
                'D' => Color32::from_rgb(54, 118, 33),
                'S' => Color32::from_rgb(28, 66, 17),
                _ => continue,
            };
            let r = Rect::from_min_size(
                rect.min + Vec2::new(gx as f32 * cell_w, gy as f32 * cell_h),
                Vec2::new(cell_w + 0.4, cell_h + 0.4),
            );
            p.rect_filled(r, CornerRadius::ZERO, col);
        }
    }
}

#[derive(Clone, Copy)]
struct VersionArtPalette {
    sky: Color32,
    orb_glow: Color32,
    orb_core: Color32,
    orb_top: Color32,
    hill_far: Color32,
    hill_far_top: Color32,
    hill_mid: Color32,
    hill_mid_top: Color32,
    hill_near: Color32,
    tree_col: Color32,
    particle_col: Color32,
    update_tag: &'static str,
    is_dark_scene: bool,
}

fn palette_for_mc_version(ver: &str) -> VersionArtPalette {
    let v = ver.trim().to_lowercase();
    let is_snapshot = v.contains('w') || v.contains("pre") || v.contains("rc") || v.contains("alpha") || v.contains("beta");
    if !is_snapshot {
        if v.starts_with("1.21") {
            return VersionArtPalette {
                sky: Color32::from_rgb(13, 25, 24),
                orb_glow: Color32::from_rgb(76, 46, 24),
                orb_core: Color32::from_rgb(218, 122, 54),
                orb_top: Color32::from_rgb(246, 174, 102),
                hill_far: Color32::from_rgb(22, 52, 48),
                hill_far_top: Color32::from_rgb(64, 152, 134),
                hill_mid: Color32::from_rgb(16, 38, 36),
                hill_mid_top: Color32::from_rgb(186, 104, 48),
                hill_near: Color32::from_rgb(11, 22, 22),
                tree_col: Color32::from_rgb(38, 88, 78),
                particle_col: Color32::from_rgb(245, 186, 98),
                update_tag: "TRICKY TRIALS • 1.21",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.20") {
            return VersionArtPalette {
                sky: Color32::from_rgb(24, 18, 28),
                orb_glow: Color32::from_rgb(78, 38, 62),
                orb_core: Color32::from_rgb(238, 148, 188),
                orb_top: Color32::from_rgb(255, 204, 226),
                hill_far: Color32::from_rgb(38, 36, 48),
                hill_far_top: Color32::from_rgb(98, 152, 86),
                hill_mid: Color32::from_rgb(28, 44, 28),
                hill_mid_top: Color32::from_rgb(228, 134, 174),
                hill_near: Color32::from_rgb(16, 26, 16),
                tree_col: Color32::from_rgb(218, 122, 164),
                particle_col: Color32::from_rgb(255, 182, 212),
                update_tag: "TRAILS & TALES • 1.20",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.19") {
            return VersionArtPalette {
                sky: Color32::from_rgb(7, 15, 20),
                orb_glow: Color32::from_rgb(12, 54, 66),
                orb_core: Color32::from_rgb(28, 188, 198),
                orb_top: Color32::from_rgb(112, 238, 242),
                hill_far: Color32::from_rgb(14, 30, 38),
                hill_far_top: Color32::from_rgb(22, 124, 134),
                hill_mid: Color32::from_rgb(10, 22, 28),
                hill_mid_top: Color32::from_rgb(34, 166, 174),
                hill_near: Color32::from_rgb(6, 13, 17),
                tree_col: Color32::from_rgb(16, 44, 48),
                particle_col: Color32::from_rgb(74, 236, 238),
                update_tag: "THE WILD UPDATE • 1.19",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.18") || v.starts_with("1.17") {
            return VersionArtPalette {
                sky: Color32::from_rgb(14, 24, 34),
                orb_glow: Color32::from_rgb(38, 62, 82),
                orb_core: Color32::from_rgb(192, 222, 242),
                orb_top: Color32::from_rgb(236, 248, 255),
                hill_far: Color32::from_rgb(30, 48, 62),
                hill_far_top: Color32::from_rgb(218, 232, 242),
                hill_mid: Color32::from_rgb(24, 42, 46),
                hill_mid_top: Color32::from_rgb(92, 174, 68),
                hill_near: Color32::from_rgb(14, 24, 28),
                tree_col: Color32::from_rgb(22, 52, 34),
                particle_col: Color32::from_rgb(220, 240, 255),
                update_tag: "CAVES & CLIFFS • 1.18",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.16") {
            return VersionArtPalette {
                sky: Color32::from_rgb(26, 10, 12),
                orb_glow: Color32::from_rgb(86, 26, 18),
                orb_core: Color32::from_rgb(228, 92, 42),
                orb_top: Color32::from_rgb(252, 168, 76),
                hill_far: Color32::from_rgb(54, 18, 22),
                hill_far_top: Color32::from_rgb(142, 36, 42),
                hill_mid: Color32::from_rgb(38, 13, 16),
                hill_mid_top: Color32::from_rgb(188, 56, 44),
                hill_near: Color32::from_rgb(20, 7, 9),
                tree_col: Color32::from_rgb(76, 20, 28),
                particle_col: Color32::from_rgb(255, 164, 68),
                update_tag: "NETHER UPDATE • 1.16",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.15") || v.starts_with("1.14") {
            return VersionArtPalette {
                sky: Color32::from_rgb(28, 22, 12),
                orb_glow: Color32::from_rgb(84, 58, 20),
                orb_core: Color32::from_rgb(236, 178, 58),
                orb_top: Color32::from_rgb(255, 224, 126),
                hill_far: Color32::from_rgb(44, 52, 22),
                hill_far_top: Color32::from_rgb(112, 152, 54),
                hill_mid: Color32::from_rgb(30, 40, 16),
                hill_mid_top: Color32::from_rgb(92, 148, 48),
                hill_near: Color32::from_rgb(18, 24, 10),
                tree_col: Color32::from_rgb(24, 46, 16),
                particle_col: Color32::from_rgb(255, 214, 92),
                update_tag: "VILLAGE & BEES",
                is_dark_scene: true,
            };
        } else if v.starts_with("1.13") {
            return VersionArtPalette {
                sky: Color32::from_rgb(9, 24, 34),
                orb_glow: Color32::from_rgb(18, 66, 86),
                orb_core: Color32::from_rgb(54, 182, 214),
                orb_top: Color32::from_rgb(142, 228, 246),
                hill_far: Color32::from_rgb(16, 44, 62),
                hill_far_top: Color32::from_rgb(42, 134, 164),
                hill_mid: Color32::from_rgb(12, 34, 48),
                hill_mid_top: Color32::from_rgb(218, 92, 134),
                hill_near: Color32::from_rgb(8, 20, 30),
                tree_col: Color32::from_rgb(28, 96, 86),
                particle_col: Color32::from_rgb(146, 232, 250),
                update_tag: "UPDATE AQUATIC • 1.13",
                is_dark_scene: true,
            };
        }
    }

    let p = pal();
    VersionArtPalette {
        sky: p.bg_hero_sky,
        orb_glow: p.hero_sun_glow,
        orb_core: VYNX_GREEN,
        orb_top: VYNX_GREEN_TOP,
        hill_far: p.hero_hill_far,
        hill_far_top: p.hero_hill_far_top,
        hill_mid: p.hero_hill_mid,
        hill_mid_top: p.hero_hill_mid_top,
        hill_near: p.hero_hill_near,
        tree_col: if p.is_light { Color32::from_rgb(46, 108, 32) } else { p.hero_hill_near },
        particle_col: Color32::from_rgb(154, 236, 124),
        update_tag: "VYNX EDITION",
        is_dark_scene: !p.is_light,
    }
}

fn draw_vynx_version_hero(
    painter: &egui::Painter,
    rect: Rect,
    mc_ver: &str,
    badge_label: &str,
    subtitle: &str,
    is_running: bool,
    is_installed: bool,
    time: f64,
    px: f32,
    py: f32,
) {
    let p = painter.with_clip_rect(rect);
    let art = palette_for_mc_version(mc_ver);
    p.rect_filled(rect, CornerRadius::ZERO, art.sky);
    let w = rect.width();
    let h = rect.height();
    let grid = (w / 24.0).clamp(24.0, 38.0);

    for (idx, (sx, sy, sz)) in [
        (0.58, 0.14, 4.0_f32),
        (0.46, 0.09, 4.5_f32),
        (0.38, 0.22, 3.5_f32),
        (0.52, 0.28, 4.0_f32),
        (0.64, 0.34, 4.5_f32),
        (0.28, 0.16, 3.5_f32),
    ]
    .iter()
    .enumerate()
    {
        let pulse = (0.38 + 0.62 * ((time * 1.9 + idx as f64 * 1.1).sin() * 0.5 + 0.5)) as f32;
        let pos = Pos2::new(rect.left() + w * sx - px * 8.0, rect.top() + h * sy - py * 5.0);
        p.rect_filled(
            Rect::from_center_size(pos, Vec2::splat(*sz)),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(art.particle_col.r(), art.particle_col.g(), art.particle_col.b(), (225.0 * pulse) as u8),
        );
    }

    let breathe = ((time * 1.4).sin() * 3.5) as f32;
    let sun_center = Pos2::new(rect.left() + w * 0.54 - px * 14.0, rect.top() + h * 0.29 - py * 9.0);
    let sun_core = (h * 0.18).clamp(48.0, 74.0);
    p.rect_filled(Rect::from_center_size(sun_center, Vec2::splat(sun_core * 2.25 + breathe * 1.6)), CornerRadius::ZERO, art.orb_glow.linear_multiply(0.65));
    p.rect_filled(Rect::from_center_size(sun_center, Vec2::splat(sun_core * 1.55 + breathe * 0.8)), CornerRadius::ZERO, art.orb_glow);
    let core_rect = Rect::from_center_size(sun_center, Vec2::splat(sun_core));
    p.rect_filled(core_rect, CornerRadius::ZERO, art.orb_core);
    p.rect_filled(Rect::from_min_size(core_rect.min, Vec2::new(core_rect.width(), 4.0)), CornerRadius::ZERO, art.orb_top);

    for &(cx, cy, cw_c, ch_c, spd) in &[
        (0.14, 0.18, 96.0_f32, 16.0_f32, 0.009),
        (0.42, 0.34, 118.0_f32, 18.0_f32, 0.006),
        (0.72, 0.24, 84.0_f32, 14.0_f32, 0.011),
    ] {
        let drift = ((cx + time * spd) % 1.24 - 0.12) as f32;
        let cpos = Pos2::new(rect.left() + w * drift - px * 18.0, rect.top() + h * cy - py * 10.0);
        let cloud_c = Color32::from_rgba_unmultiplied(art.orb_top.r(), art.orb_top.g(), art.orb_top.b(), 26);
        p.rect_filled(Rect::from_center_size(cpos, Vec2::new(cw_c, ch_c)), CornerRadius::ZERO, cloud_c);
        p.rect_filled(Rect::from_center_size(cpos - Vec2::new(0.0, ch_c * 0.5), Vec2::new(cw_c * 0.58, ch_c * 0.6)), CornerRadius::ZERO, cloud_c);
    }

    let draw_stepped_ridge = |heights: &[f32], fill: Color32, top_trim: Option<Color32>, par_x: f32, par_y: f32| {
        let cols = heights.len();
        let pad_x = 46.0;
        let col_w = (w + pad_x * 2.0) / (cols as f32);
        for (i, &ratio) in heights.iter().enumerate() {
            let x0 = rect.left() - pad_x + (i as f32) * col_w - px * par_x;
            let x1 = x0 + col_w + 0.8;
            let top_y = rect.bottom() - h * ratio - py * par_y;
            p.rect_filled(Rect::from_min_max(Pos2::new(x0, top_y), Pos2::new(x1, rect.bottom() + 26.0)), CornerRadius::ZERO, fill);
            if let Some(trim) = top_trim {
                p.rect_filled(Rect::from_min_size(Pos2::new(x0, top_y), Vec2::new(x1 - x0, 4.5)), CornerRadius::ZERO, trim);
            }
        }
    };

    draw_stepped_ridge(&[0.34, 0.42, 0.48, 0.40, 0.32, 0.36, 0.42, 0.46, 0.56, 0.54, 0.44, 0.50, 0.60, 0.58, 0.50, 0.44], art.hill_far, Some(art.hill_far_top), 18.0, 9.0);
    draw_stepped_ridge(&[0.26, 0.32, 0.34, 0.28, 0.22, 0.28, 0.34, 0.30, 0.38, 0.40, 0.34, 0.36, 0.42, 0.45, 0.38, 0.30], art.hill_mid, Some(art.hill_mid_top), 30.0, 14.0);
    draw_stepped_ridge(&[0.15, 0.20, 0.18, 0.14, 0.10, 0.14, 0.18, 0.12, 0.16, 0.21, 0.18, 0.14, 0.20, 0.24, 0.20, 0.16], art.hill_near, None, 42.0, 19.0);

    let draw_voxel_tree = |cx_ratio: f32, base_ratio: f32, scale: f32, col: Color32| {
        let u = (grid * 0.46 * scale).max(10.0);
        let cx = rect.left() + w * cx_ratio - px * 46.0;
        let base_y = rect.bottom() - h * base_ratio - py * 20.0;
        p.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 0.5, base_y - u * 2.5), Pos2::new(cx + u * 0.5, rect.bottom() + 20.0)), CornerRadius::ZERO, art.hill_near);
        p.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 1.5, base_y - u * 4.5), Pos2::new(cx + u * 1.5, base_y - u * 2.1)), CornerRadius::ZERO, col);
        p.rect_filled(Rect::from_min_max(Pos2::new(cx - u * 0.85, base_y - u * 5.6), Pos2::new(cx + u * 0.85, base_y - u * 4.3)), CornerRadius::ZERO, col);
    };
    draw_voxel_tree(0.11, 0.19, 1.15, art.tree_col);
    draw_voxel_tree(0.32, 0.14, 0.92, art.tree_col);
    draw_voxel_tree(0.56, 0.16, 1.05, art.tree_col);

    for i in 0..12 {
        let fi = i as f64;
        let fx = ((0.06 + 0.055 * fi + (time * 0.22 + fi).sin() * 0.03) as f32).clamp(0.03, 0.65);
        let fy = ((0.44 + 0.04 * (i % 5) as f64 + (time * 0.65 + fi * 1.4).cos() * 0.06) as f32).clamp(0.25, 0.92);
        let glow = (0.35 + 0.65 * ((time * 2.4 + fi * 1.2).sin() * 0.5 + 0.5)) as f32;
        let fp = Pos2::new(rect.left() + w * fx - px * 38.0, rect.top() + h * fy - py * 18.0);
        p.rect_filled(
            Rect::from_center_size(fp, Vec2::splat(4.5)),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(art.particle_col.r(), art.particle_col.g(), art.particle_col.b(), (215.0 * glow) as u8),
        );
    }

    let title_origin = rect.min + Vec2::new(34.0, 32.0);
    let hero_text_col = if art.is_dark_scene { Color32::from_rgb(245, 250, 244) } else { pal().text_main };
    draw_geometric_vynx_wordmark_colored(&p, title_origin, 50.0, hero_text_col, art.orb_core);

    p.text(title_origin + Vec2::new(2.0, 62.0), Align2::LEFT_TOP, subtitle, FontId::proportional(13.5), hero_text_col);

    let utag_font = FontId::new(10.5, FontFamily::Name("bold".into()));
    let utag_galley = p.layout_no_wrap(art.update_tag.to_string(), utag_font.clone(), art.orb_top);
    let utag_r = Rect::from_min_size(title_origin + Vec2::new(2.0, 86.0), Vec2::new((utag_galley.size().x + 18.0).clamp(100.0, 260.0), 22.0));
    p.rect_filled(utag_r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(8, 16, 10, 195));
    p.rect_stroke(utag_r, CornerRadius::ZERO, Stroke::new(1.0_f32, art.orb_core), StrokeKind::Inside);
    p.text(utag_r.center(), Align2::CENTER_CENTER, art.update_tag, utag_font, art.orb_top);

    let status_suffix = if is_running { "RUNNING" } else if is_installed { "READY" } else { "NOT INSTALLED" };
    let full_badge = format!("{}  •  {}", badge_label, status_suffix);
    let badge_font = FontId::new(11.5, FontFamily::Name("bold".into()));
    let galley = p.layout_no_wrap(full_badge.clone(), badge_font.clone(), Color32::from_rgb(242, 250, 240));
    let badge_rect = Rect::from_min_size(Pos2::new(rect.left() + 28.0, rect.bottom() - 44.0), Vec2::new((galley.size().x + 36.0).min(w * 0.6), 27.0));
    p.rect_filled(badge_rect, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(8, 15, 7, 224));
    p.rect_stroke(badge_rect, CornerRadius::ZERO, Stroke::new(1.0_f32, if is_running { VYNX_GREEN } else { art.orb_core }), StrokeKind::Inside);
    let dot_col = if is_running { VYNX_GREEN_TOP } else if is_installed { VYNX_GREEN } else { WARN_AMBER };
    p.rect_filled(Rect::from_center_size(Pos2::new(badge_rect.left() + 13.0, badge_rect.center().y), Vec2::splat(7.0)), CornerRadius::ZERO, dot_col);
    p.text(Pos2::new(badge_rect.left() + 24.0, badge_rect.center().y), Align2::LEFT_CENTER, full_badge, badge_font, Color32::from_rgb(242, 250, 240));

    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);
}

fn draw_cancel_small_button(ui: &mut Ui, label: &str, locked: bool, lang: Language) -> bool {
    if locked {
        let resp = ui.add_enabled(
            false,
            egui::Button::new(RichText::new(label).size(12.0).strong().color(Color32::from_rgb(138, 144, 138)))
                .fill(Color32::from_rgb(56, 60, 56))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(76, 80, 76)))
                .corner_radius(CornerRadius::ZERO)
                .min_size(Vec2::new(0.0, 28.0)),
        );
        resp.on_disabled_hover_text(match lang {
            Language::Vi => "Không thể hủy trong bước cài đặt quan trọng để tránh lỗi game.",
            Language::Zh => "关键安装步骤中禁止取消，以防文件损坏。",
            Language::En => "Cancel is locked during critical installation steps to prevent file corruption.",
        });
        false
    } else {
        boxy_small_button(ui, label, false).clicked()
    }
}

fn draw_geometric_vynx_wordmark(p: &egui::Painter, origin: Pos2, h: f32) {
    draw_geometric_vynx_wordmark_colored(p, origin, h, pal().text_main, VYNX_GREEN);
}

fn draw_geometric_vynx_wordmark_colored(p: &egui::Painter, origin: Pos2, h: f32, col: Color32, accent: Color32) {
    let t = h * 0.245;
    let gap = h * 0.22;

    let mut x = origin.x;
    let y = origin.y;

    let vw = h * 0.88;
    let v_pts = [
        Pos2::new(x, y),
        Pos2::new(x + t * 1.15, y),
        Pos2::new(x + vw * 0.5, y + h - t * 1.05),
        Pos2::new(x + vw - t * 1.15, y),
        Pos2::new(x + vw, y),
        Pos2::new(x + vw * 0.5 + t * 0.52, y + h),
        Pos2::new(x + vw * 0.5 - t * 0.52, y + h),
    ];
    p.add(egui::Shape::convex_polygon(vec![v_pts[0], v_pts[1], v_pts[2], v_pts[6]], accent, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![v_pts[3], v_pts[4], v_pts[5], v_pts[6], v_pts[2]], col, Stroke::NONE));
    x += vw + gap * 0.7;

    let yw = h * 0.84;
    let ym = y + h * 0.54;
    p.add(egui::Shape::convex_polygon(vec![Pos2::new(x, y), Pos2::new(x + t * 1.15, y), Pos2::new(x + yw * 0.5 + t * 0.2, ym), Pos2::new(x + yw * 0.5 - t * 0.5, ym)], col, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![Pos2::new(x + yw - t * 1.15, y), Pos2::new(x + yw, y), Pos2::new(x + yw * 0.5 + t * 0.5, ym), Pos2::new(x + yw * 0.5 - t * 0.2, ym)], col, Stroke::NONE));
    p.rect_filled(Rect::from_min_max(Pos2::new(x + yw * 0.5 - t * 0.5, ym - 2.0), Pos2::new(x + yw * 0.5 + t * 0.5, y + h)), CornerRadius::ZERO, col);
    x += yw + gap * 0.9;

    let nw = h * 0.84;
    p.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(t, h)), CornerRadius::ZERO, col);
    p.rect_filled(Rect::from_min_size(Pos2::new(x + nw - t, y), Vec2::new(t, h)), CornerRadius::ZERO, col);
    p.add(egui::Shape::convex_polygon(vec![Pos2::new(x, y), Pos2::new(x + t * 1.1, y), Pos2::new(x + nw, y + h), Pos2::new(x + nw - t * 1.1, y + h)], col, Stroke::NONE));
    x += nw + gap;

    let xw = h * 0.84;
    p.add(egui::Shape::convex_polygon(vec![Pos2::new(x, y), Pos2::new(x + t * 1.2, y), Pos2::new(x + xw, y + h), Pos2::new(x + xw - t * 1.2, y + h)], col, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![Pos2::new(x + xw - t * 1.2, y), Pos2::new(x + xw, y), Pos2::new(x + t * 1.2, y + h), Pos2::new(x, y + h)], col, Stroke::NONE));
}

fn draw_smooth_progress_bar(
    p: &egui::Painter,
    rect: Rect,
    fill_ratio: f32,
    subtle_ready: bool,
    shimmer: bool,
    time: f64,
) {
    p.rect_filled(rect, CornerRadius::ZERO, pal().bg_inset);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_line), StrokeKind::Inside);
    let clamped = fill_ratio.clamp(0.0, 1.0);
    if clamped > 0.0 {
        let inner = rect.shrink(1.0);
        let fill_w = (inner.width() * clamped).max(3.0);
        let fill_rect = Rect::from_min_size(inner.min, Vec2::new(fill_w, inner.height()));
        let fill_col = if subtle_ready { Color32::from_rgb(40, 84, 29) } else { VYNX_GREEN };
        p.rect_filled(fill_rect, CornerRadius::ZERO, fill_col);
        let top_col = if subtle_ready { Color32::from_rgb(64, 128, 46) } else { VYNX_GREEN_TOP };
        p.rect_filled(Rect::from_min_size(fill_rect.min, Vec2::new(fill_rect.width(), 2.0)), CornerRadius::ZERO, top_col);

        // Clean animated bright sweep across the active download bar
        if shimmer && fill_w > 24.0 {
            let phase = ((time * 0.85) % 1.0) as f32;
            let sweep_w = 56.0_f32.min(fill_w * 0.35);
            let sx = fill_rect.left() - sweep_w + (fill_w + sweep_w) * phase;
            let sr = Rect::from_min_size(Pos2::new(sx, fill_rect.top()), Vec2::new(sweep_w, fill_rect.height())).intersect(fill_rect);
            if sr.width() > 1.0 {
                p.rect_filled(sr, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(186, 245, 162, 65));
            }
        }
    }
}

fn draw_vynx_play_button(ui: &mut Ui, id: &str, rect: Rect, label: &str, is_danger: bool, enabled: bool) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, ui.id().with(id), sense);
    let hover_t = ui.ctx().animate_bool_with_time(ui.id().with((id, "hv")), enabled && resp.hovered(), 0.12);
    let p = ui.painter();

    let (fill, top, bot) = if !enabled {
        (Color32::from_rgb(30, 48, 25), Color32::from_rgb(44, 66, 38), Color32::from_rgb(20, 34, 17))
    } else if is_danger {
        (lerp_color(ERR_BTN, Color32::from_rgb(208, 56, 66), hover_t), ERR_BTN_TOP, ERR_BTN_BOTTOM)
    } else if resp.is_pointer_button_down_on() {
        (VYNX_GREEN_ACTIVE, VYNX_GREEN_BOTTOM, VYNX_GREEN_TOP)
    } else {
        (lerp_color(VYNX_GREEN, VYNX_GREEN_HOVER, hover_t), VYNX_GREEN_TOP, VYNX_GREEN_BOTTOM)
    };

    p.rect_filled(rect, CornerRadius::ZERO, fill);
    p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width(), 3.0)), CornerRadius::ZERO, top);
    p.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 5.0), rect.max), CornerRadius::ZERO, bot);

    let font_size = if label.len() <= 8 { 19.0 } else { 14.5 };
    p.text(rect.center() - Vec2::new(0.0, 1.5), Align2::CENTER_CENTER, label, FontId::new(font_size, FontFamily::Name("bold".into())), Color32::WHITE);

    enabled && resp.clicked()
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
        255,
    )
}

fn build_head_texture(ctx: &egui::Context, account_id: &str, skin: &RgbaImage) -> TextureHandle {
    let mut out = vec![0u8; 8 * 8 * 4];
    for y in 0..8 {
        for x in 0..8 {
            let base = skin.get_pixel(8 + x, 8 + y);
            let hat = skin.get_pixel(40 + x, 8 + y);
            let idx = ((y * 8 + x) * 4) as usize;
            if hat[3] == 255 {
                out[idx..idx + 4].copy_from_slice(&hat.0);
            } else if hat[3] > 0 {
                let a = hat[3] as f32 / 255.0;
                for c in 0..3 {
                    out[idx + c] = (hat[c] as f32 * a + base[c] as f32 * (1.0 - a)) as u8;
                }
                out[idx + 3] = 255;
            } else {
                out[idx..idx + 4].copy_from_slice(&base.0);
                out[idx + 3] = 255;
            }
        }
    }
    let img = ColorImage::from_rgba_unmultiplied([8, 8], &out);
    ctx.load_texture(format!("head_{}", account_id), img, TextureOptions::NEAREST)
}

fn draw_account_avatar(p: &egui::Painter, rect: Rect, account: Option<&Account>, custom_tex: Option<&TextureHandle>) {
    if let Some(tex) = custom_tex {
        p.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, VYNX_GREEN), StrokeKind::Inside);
        return;
    }
    draw_player_head(p, rect, account);
}

fn install_clean_segoe_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe_ui".to_owned());
    }

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeuib.ttf") {
        fonts.font_data.insert("segoe_bold".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.insert(FontFamily::Name("bold".into()), vec!["segoe_bold".to_owned(), "segoe_ui".to_owned()]);
    } else {
        fonts.families.insert(
            FontFamily::Name("bold".into()),
            fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default(),
        );
    }

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\consola.ttf") {
        let mut fd = FontData::from_owned(bytes);
        fd.tweak.y_offset_factor = 0.08;
        fonts.font_data.insert("consolas".to_owned(), Arc::new(fd));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "consolas".to_owned());
    }

    // Load Windows built-in Microsoft YaHei (CJK) fallback so Chinese (中文) renders crystal-sharp!
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\msyh.ttc")
        .or_else(|_| std::fs::read(r"C:\Windows\Fonts\simhei.ttf"))
    {
        fonts.font_data.insert("msyh".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().push("msyh".to_owned());
        fonts.families.entry(FontFamily::Name("bold".into())).or_default().push("msyh".to_owned());
        fonts.families.entry(FontFamily::Monospace).or_default().push("msyh".to_owned());
    }

    ctx.set_fonts(fonts);
}

fn apply_vynx_green_style(ctx: &egui::Context) {
    let p = pal();
    ctx.set_theme(if p.is_light { egui::Theme::Light } else { egui::Theme::Dark });
    let mut style = (*ctx.style()).clone();
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.visuals = if p.is_light { egui::Visuals::light() } else { egui::Visuals::dark() };
    style.visuals.window_corner_radius = CornerRadius::ZERO;
    style.visuals.menu_corner_radius = CornerRadius::ZERO;
    style.visuals.panel_fill = p.bg_deep;
    style.visuals.window_fill = p.bg_panel;
    style.visuals.extreme_bg_color = p.bg_inset;
    style.visuals.faint_bg_color = p.bg_panel;
    style.visuals.override_text_color = Some(p.text_main);
    style.visuals.selection.bg_fill = VYNX_GREEN;
    style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    let zero = CornerRadius::ZERO;
    style.visuals.widgets.noninteractive.corner_radius = zero;
    style.visuals.widgets.inactive.corner_radius = zero;
    style.visuals.widgets.hovered.corner_radius = zero;
    style.visuals.widgets.active.corner_radius = zero;
    style.visuals.widgets.open.corner_radius = zero;

    style.visuals.widgets.noninteractive.bg_fill = p.bg_panel;
    style.visuals.widgets.noninteractive.weak_bg_fill = p.bg_panel;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_line);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_main);

    style.visuals.widgets.inactive.bg_fill = p.bg_card;
    style.visuals.widgets.inactive.weak_bg_fill = p.bg_card;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_line);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_main);

    style.visuals.widgets.hovered.bg_fill = p.bg_hover;
    style.visuals.widgets.hovered.weak_bg_fill = p.bg_hover;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, VYNX_GREEN);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_main);

    style.visuals.widgets.active.bg_fill = VYNX_GREEN_ACTIVE;
    style.visuals.widgets.active.weak_bg_fill = VYNX_GREEN_ACTIVE;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, VYNX_GREEN_TOP);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    ctx.set_style(style);
}

fn build_crash_report(
    version_id: &str,
    exit_code: i32,
    instance_dir: &PathBuf,
    logs: &[LogEntry],
    lang: Language,
) -> CrashReportData {
    let is_vi = lang == Language::Vi;
    let crash_dir = instance_dir.join("crash-reports");

    // Check for a fresh crash report written within the last 120s
    let mut latest_file_content: Option<String> = None;
    if let Ok(rd) = std::fs::read_dir(&crash_dir) {
        let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("txt") {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mod_t) = meta.modified() {
                        if mod_t.elapsed().map(|d| d.as_secs() < 120).unwrap_or(false) {
                            if newest.as_ref().map(|(t, _)| mod_t > *t).unwrap_or(true) {
                                newest = Some((mod_t, p));
                            }
                        }
                    }
                }
            }
        }
        if let Some((_, path)) = newest {
            if let Ok(txt) = std::fs::read_to_string(&path) {
                latest_file_content = Some(txt);
            }
        }
    }

    let tail_logs: String = logs
        .iter()
        .rev()
        .take(120)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|l| format!("[{}] {}", l.time, l.text))
        .collect::<Vec<_>>()
        .join("\n");

    let combined = match latest_file_content {
        Some(ref cr) => format!("{}\n\n=== RECENT CONSOLE OUTPUT ===\n{}", cr, tail_logs),
        None => tail_logs,
    };

    let lower = combined.to_lowercase();
    let (diagnosis_title, diagnosis_hint) = if lower.contains("outofmemoryerror") || lower.contains("java heap space") {
        if is_vi {
            (
                "Nguyên nhân phát hiện: Thiếu bộ nhớ RAM (OutOfMemoryError)".to_string(),
                "Hãy vào Cài đặt -> Bộ nhớ RAM và tăng RAM tối đa (Xmx) lên 4096 MB hoặc 6144 MB rồi thử lại.".to_string(),
            )
        } else {
            (
                "Detected Cause: Out of Memory (OutOfMemoryError)".to_string(),
                "Open Settings -> Memory and increase Max RAM (Xmx) to 4096 MB or 6144 MB, then relaunch.".to_string(),
            )
        }
    } else if lower.contains("unsupportedclassversionerror") || lower.contains("class file version") {
        if is_vi {
            (
                "Nguyên nhân phát hiện: Sai phiên bản Java Runtime".to_string(),
                "Hãy vào Cài đặt -> Java Runtime và chọn 'Tự động (Mojang)' để launcher tự chọn đúng Java 8/17/21 cho phiên bản này.".to_string(),
            )
        } else {
            (
                "Detected Cause: Incompatible Java Version".to_string(),
                "Go to Settings -> Java Runtime and switch to 'Auto (Mojang)' so the right Java 8/17/21 is used.".to_string(),
            )
        }
    } else if lower.contains("glfw error") || lower.contains("pixel format not accelerated") || lower.contains("opengl") {
        if is_vi {
            (
                "Nguyên nhân phát hiện: Lỗi Driver đồ họa / OpenGL".to_string(),
                "Hãy cập nhật driver card màn hình (NVIDIA / AMD / Intel) hoặc tắt chế độ toàn màn hình trong Cài đặt.".to_string(),
            )
        } else {
            (
                "Detected Cause: Graphics Driver / OpenGL Error".to_string(),
                "Update your GPU drivers (NVIDIA / AMD / Intel) or try disabling Fullscreen in Settings.".to_string(),
            )
        }
    } else if lower.contains("mixin") || lower.contains("modresolutionexception") || lower.contains("missing or unsupported mandatory dependencies") || lower.contains("fml.modloading") {
        if is_vi {
            (
                "Nguyên nhân phát hiện: Xung đột Mod hoặc thiếu Mod nền".to_string(),
                "Một mod trong thư mục mods/ không tương thích phiên bản Minecraft hoặc thiếu thư viện phụ thuộc (ví dụ Fabric API). Hãy vào tab Mods -> Đã cài để tắt bớt mod bị lỗi.".to_string(),
            )
        } else {
            (
                "Detected Cause: Mod Conflict or Missing Dependency".to_string(),
                "A mod in mods/ is incompatible with this Minecraft version or missing a dependency (e.g. Fabric API). Open Mods -> Installed to disable the conflicting mod.".to_string(),
            )
        }
    } else if is_vi {
        (
            format!("Minecraft thoát với mã lỗi {} — Kiểm tra log bên dưới", exit_code),
            "Bạn có thể sao chép Crash Log để xem chi tiết, kiểm tra thư mục mods/ hoặc tăng RAM trong Cài đặt.".to_string(),
        )
    } else {
        (
            format!("Minecraft exited with code {} — Inspect the log below", exit_code),
            "You can copy the Crash Log for details, check your mods/ folder, or adjust RAM/Java in Settings.".to_string(),
        )
    };

    CrashReportData {
        version_id: version_id.to_string(),
        exit_code,
        diagnosis_title,
        diagnosis_hint,
        report_text: if combined.trim().is_empty() {
            format!("No crash output captured (exit code {}).", exit_code)
        } else {
            combined
        },
        crash_dir,
    }
}

fn vynx_search_box(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(width)
            .min_size(Vec2::new(width, 28.0))
            .margin(Margin::symmetric(10, 6))
            .vertical_align(Align::Center)
            .font(FontId::proportional(13.0)),
    )
}

#[derive(Clone, Copy)]
enum NavIcon {
    Play,
    Blocks,
    Mods,
    Users,
    Logs,
    Settings,
}

fn sidebar_nav_row(ui: &mut Ui, label: &str, badge: Option<String>, active: bool, icon: NavIcon) -> (bool, Rect) {
    let rect = ui.allocate_space(Vec2::new(ui.available_width(), 42.0)).1;
    let resp = ui.interact(rect, ui.id().with(("vnav", label)), Sense::click());
    let hover_t = ui.ctx().animate_bool_with_time(ui.id().with(("vnav_h", label)), resp.hovered(), 0.10);

    let bg = if active {
        pal().bg_active_nav
    } else if hover_t > 0.01 {
        lerp_color(pal().bg_sidebar, pal().bg_hover, hover_t)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);

    draw_minimal_nav_icon(ui.painter(), Pos2::new(rect.left() + 28.0, rect.center().y), icon, if active { pal().text_main } else { pal().text_sub });
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(13.5, if active { FontFamily::Name("bold".into()) } else { FontFamily::Proportional }),
        if active { pal().text_main } else { pal().text_sub },
    );

    if let Some(b) = badge {
        let is_live = b == "LIVE";
        let b_rect = Rect::from_center_size(Pos2::new(rect.right() - 24.0, rect.center().y), Vec2::new(if is_live { 36.0 } else { 24.0 }, 18.0));
        ui.painter().rect_filled(b_rect, CornerRadius::ZERO, if is_live { VYNX_GREEN } else { pal().bg_card });
        ui.painter().text(b_rect.center(), Align2::CENTER_CENTER, b, FontId::new(10.5, FontFamily::Name("bold".into())), if is_live { Color32::WHITE } else { pal().accent_text });
    }
    (resp.clicked(), rect)
}

fn draw_minimal_nav_icon(p: &egui::Painter, c: Pos2, icon: NavIcon, col: Color32) {
    match icon {
        NavIcon::Play => {
            p.add(egui::Shape::convex_polygon(vec![c + Vec2::new(-4.0, -5.5), c + Vec2::new(5.5, 0.0), c + Vec2::new(-4.0, 5.5)], col, Stroke::NONE));
        }
        NavIcon::Blocks => {
            for (dx, dy) in [(-5.0, -5.0), (1.0, -5.0), (-5.0, 1.0), (1.0, 1.0)] {
                p.rect_filled(Rect::from_min_size(c + Vec2::new(dx, dy), Vec2::splat(4.5)), CornerRadius::ZERO, col);
            }
        }
        NavIcon::Mods => {
            p.rect_filled(Rect::from_center_size(c, Vec2::new(11.0, 3.5)), CornerRadius::ZERO, col);
            p.rect_filled(Rect::from_center_size(c, Vec2::new(3.5, 11.0)), CornerRadius::ZERO, col);
        }
        NavIcon::Users => {
            p.rect_filled(Rect::from_center_size(c + Vec2::new(0.0, -3.5), Vec2::splat(5.0)), CornerRadius::ZERO, col);
            p.rect_filled(Rect::from_center_size(c + Vec2::new(0.0, 3.5), Vec2::new(10.0, 4.5)), CornerRadius::ZERO, col);
        }
        NavIcon::Logs => {
            for (dy, w) in [(-4.0, 11.0), (0.0, 11.0), (4.0, 7.5)] {
                p.rect_filled(Rect::from_min_size(c + Vec2::new(-5.5, dy - 1.0), Vec2::new(w, 2.0)), CornerRadius::ZERO, col);
            }
        }
        NavIcon::Settings => {
            for (dy, knob_x) in [(-3.5, 2.0), (3.5, -2.5)] {
                p.rect_filled(Rect::from_min_size(c + Vec2::new(-5.5, dy - 0.8), Vec2::new(11.0, 1.6)), CornerRadius::ZERO, col);
                p.rect_filled(Rect::from_center_size(c + Vec2::new(knob_x, dy), Vec2::new(3.5, 4.5)), CornerRadius::ZERO, col);
            }
        }
    }
}

/// Strictly bounded two-zone page header so subtitle NEVER collides with right-side action buttons!
fn page_header(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    right_reserve: f32,
    right_actions: impl FnOnce(&mut Ui),
) {
    Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::symmetric(16, 14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let total_w = ui.available_width();
        let left_max = (total_w - right_reserve - 16.0).max(180.0);

        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(left_max, 42.0), |ui| {
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(title).font(FontId::new(16.0, FontFamily::Name("bold".into()))).color(pal().text_main)).truncate());
                    ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(pal().text_muted)).truncate());
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), right_actions);
        });
    });
}

fn boxy_tiny_button(ui: &mut Ui, label: &str, active: bool) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(10.5).strong().color(if active { Color32::WHITE } else { pal().text_sub }))
            .fill(if active { VYNX_GREEN } else { pal().bg_inset })
            .stroke(Stroke::new(1.0_f32, if active { VYNX_GREEN_TOP } else { pal().border_line }))
            .corner_radius(CornerRadius::ZERO)
            .min_size(Vec2::new(0.0, 21.0)),
    )
}

fn boxy_small_button(ui: &mut Ui, label: &str, primary: bool) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).strong().color(if primary { Color32::WHITE } else { pal().text_main }))
            .fill(if primary { VYNX_GREEN } else { pal().bg_card })
            .stroke(Stroke::new(1.0_f32, if primary { VYNX_GREEN_TOP } else { pal().border_line }))
            .corner_radius(CornerRadius::ZERO)
            .min_size(Vec2::new(0.0, 28.0)),
    )
}

fn boxy_medium_button(ui: &mut Ui, label: &str, primary: bool) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.5).strong().color(if primary { Color32::WHITE } else { pal().text_main }))
            .fill(if primary { VYNX_GREEN } else { pal().bg_card })
            .stroke(Stroke::new(1.0_f32, if primary { VYNX_GREEN_TOP } else { pal().border_line }))
            .corner_radius(CornerRadius::ZERO)
            .min_size(Vec2::new(0.0, 34.0)),
    )
}

fn boxy_danger_button(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).strong().color(Color32::WHITE))
            .fill(ERR_BTN)
            .stroke(Stroke::new(1.0_f32, ERR_BTN_TOP))
            .corner_radius(CornerRadius::ZERO)
            .min_size(Vec2::new(0.0, 28.0)),
    )
}

fn square_tag(ui: &mut Ui, label: &str, color: Color32) {
    Frame::new().fill(pal().bg_inset).stroke(Stroke::new(1.0_f32, color.linear_multiply(0.55))).inner_margin(Margin::symmetric(6, 2)).show(ui, |ui| {
        ui.label(RichText::new(label).font(FontId::new(10.0, FontFamily::Name("bold".into()))).color(color));
    });
}

fn kv_line(ui: &mut Ui, k: &str, v: &str, mono: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).color(pal().text_muted).size(12.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let rt = if mono { RichText::new(v).font(FontId::monospace(11.5)).color(pal().text_sub) } else { RichText::new(v).size(12.0).color(pal().text_main) };
            ui.add(egui::Label::new(rt).truncate());
        });
    });
    ui.add_space(4.0);
}

fn settings_card(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    Frame::new().fill(pal().bg_panel).stroke(Stroke::new(1.0_f32, pal().border_line)).inner_margin(Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).font(FontId::new(12.5, FontFamily::Name("bold".into()))).color(pal().accent_text));
        ui.add_space(8.0);
        body(ui);
    });
}

fn draw_loader_block(p: &egui::Painter, rect: Rect, loader: ModLoader) {
    match loader {
        ModLoader::Vanilla => draw_grass_block(p, rect),
        ModLoader::Fabric => {
            p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(28, 48, 22));
            p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, VYNX_GREEN), StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, "F", FontId::new(14.0, FontFamily::Name("bold".into())), pal().accent_text);
        }
        ModLoader::Forge => {
            p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(24, 42, 20));
            p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, WARN_AMBER), StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, "FG", FontId::new(11.0, FontFamily::Name("bold".into())), WARN_AMBER);
        }
        ModLoader::OptiFine => {
            p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(22, 44, 18));
            p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, VYNX_GREEN_TOP), StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, "OF", FontId::new(11.0, FontFamily::Name("bold".into())), pal().text_main);
        }
        ModLoader::ForgeOptiFine => {
            p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(30, 56, 22));
            p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.5_f32, VYNX_GREEN), StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, "F+", FontId::new(11.5, FontFamily::Name("bold".into())), VYNX_GREEN_TOP);
        }
    }
}

fn draw_grass_block(p: &egui::Painter, rect: Rect) {
    let u = rect.width() / 8.0;
    p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(26, 46, 21));
    p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width(), u * 3.0)), CornerRadius::ZERO, VYNX_GREEN);
    for (x, h) in [(0, 4), (2, 5), (5, 4), (7, 5)] {
        p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(x as f32 * u, u * 2.5), Vec2::new(u, (h - 2) as f32 * u)), CornerRadius::ZERO, VYNX_GREEN);
    }
    p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width(), u)), CornerRadius::ZERO, VYNX_GREEN_TOP);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_dark), StrokeKind::Inside);
}

fn draw_snapshot_block(p: &egui::Painter, rect: Rect) {
    let u = rect.width() / 8.0;
    p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(30, 50, 24));
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u, u), Vec2::splat(u * 6.0)), CornerRadius::ZERO, Color32::from_rgb(18, 32, 14));
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 2.5, u * 2.5), Vec2::splat(u * 3.0)), CornerRadius::ZERO, WARN_AMBER);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_dark), StrokeKind::Inside);
}

fn draw_historical_block(p: &egui::Painter, rect: Rect) {
    let u = rect.width() / 8.0;
    p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(24, 38, 20));
    for (x, y) in [(1, 1), (4, 2), (2, 5), (5, 5)] {
        p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(x as f32 * u, y as f32 * u), Vec2::splat(u * 1.6)), CornerRadius::ZERO, VYNX_GREEN);
    }
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_dark), StrokeKind::Inside);
}

fn draw_player_head(p: &egui::Painter, rect: Rect, account: Option<&Account>) {
    let u = rect.width() / 8.0;
    let seed: usize = account.map(|a| a.username.bytes().fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize))).unwrap_or(0);
    let skins = [
        (Color32::from_rgb(201, 155, 116), Color32::from_rgb(46, 32, 22), VYNX_GREEN),
        (Color32::from_rgb(224, 184, 146), Color32::from_rgb(34, 28, 24), pal().accent_text),
        (Color32::from_rgb(156, 108, 72), Color32::from_rgb(24, 20, 16), VYNX_GREEN_TOP),
        (Color32::from_rgb(214, 171, 130), Color32::from_rgb(84, 52, 28), Color32::from_rgb(70, 142, 46)),
    ];
    let (skin, hair, eye) = skins[seed % skins.len()];
    p.rect_filled(rect, CornerRadius::ZERO, skin);
    p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width(), u * 2.0)), CornerRadius::ZERO, hair);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(0.0, u * 2.0), Vec2::splat(u)), CornerRadius::ZERO, hair);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 7.0, u * 2.0), Vec2::splat(u)), CornerRadius::ZERO, hair);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u, u * 4.0), Vec2::splat(u)), CornerRadius::ZERO, Color32::WHITE);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 2.0, u * 4.0), Vec2::splat(u)), CornerRadius::ZERO, eye);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 5.0, u * 4.0), Vec2::splat(u)), CornerRadius::ZERO, eye);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 6.0, u * 4.0), Vec2::splat(u)), CornerRadius::ZERO, Color32::WHITE);
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 3.0, u * 5.0), Vec2::new(u * 2.0, u)), CornerRadius::ZERO, Color32::from_rgb(159, 114, 80));
    p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(u * 2.0, u * 6.0), Vec2::new(u * 4.0, u)), CornerRadius::ZERO, Color32::from_rgb(124, 82, 56));
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, pal().border_dark), StrokeKind::Inside);
}

fn version_type_label(t: &str) -> &'static str {
    match t {
        "release" => "RELEASE",
        "snapshot" => "SNAPSHOT",
        "old_beta" => "OLD BETA",
        "old_alpha" => "OLD ALPHA",
        _ => "CUSTOM",
    }
}

fn format_downloads(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M DL", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K DL", n as f64 / 1_000.0)
    } else {
        format!("{} DL", n)
    }
}

fn random_alt_name() -> String {
    let prefixes = ["Vynx", "Emerald", "Moss", "Verdant", "Craft", "Pixel", "Clover", "Leaf"];
    let suffixes = ["Runner", "Miner", "Knight", "Fox", "Scout", "Wolf", "Pro", "Cube"];
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(42);
    let a = prefixes[t % prefixes.len()];
    let b = suffixes[(t / 7) % suffixes.len()];
    let n = 10 + (t % 89);
    format!("{}{}{}", a, b, n).chars().take(16).collect()
}
