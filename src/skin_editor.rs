use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontFamily, FontId, Frame, Layout,
    Margin, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
    Vec2,
};
use image::{Rgba, RgbaImage};

use crate::resource_packs::{generate_default_skin, load_skin_rgba, save_skin_rgba};

const VYNX_GREEN: Color32 = Color32::from_rgb(82, 165, 53);
const VYNX_GREEN_TOP: Color32 = Color32::from_rgb(122, 206, 91);
const VYNX_GREEN_LIGHT: Color32 = Color32::from_rgb(144, 224, 114);
const BG_PANEL: Color32 = Color32::from_rgb(15, 27, 12);
const BG_CARD: Color32 = Color32::from_rgb(20, 36, 16);
const BG_INSET: Color32 = Color32::from_rgb(6, 10, 5);
const BORDER_LINE: Color32 = Color32::from_rgb(30, 54, 24);
const TEXT_MAIN: Color32 = Color32::from_rgb(242, 250, 240);
const TEXT_SUB: Color32 = Color32::from_rgb(176, 200, 170);
const TEXT_MUTED: Color32 = Color32::from_rgb(108, 138, 101);
const ERR_RED: Color32 = Color32::from_rgb(235, 96, 106);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkinView {
    FaceZoom,  // 8x8 Head Front (8..16, 8..16)
    HatZoom,   // 8x8 Hat Overlay (40..48, 8..16)
    FullSheet, // Full 64x64 UV Texture
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkinTool {
    Brush,
    Eraser,
    Eyedropper,
}

pub enum SkinEditorAction {
    None,
    Saved {
        account_id: String,
        skin_path: String,
        skin_slim: bool,
    },
    Cleared {
        account_id: String,
    },
    DownloadUrl {
        account_id: String,
        url_or_name: String,
    },
}

pub struct SkinEditorState {
    pub open: bool,
    pub account_id: String,
    pub username: String,
    pub skin_slim: bool,
    pub image: RgbaImage,
    pub view: SkinView,
    pub tool: SkinTool,
    pub brush_color: Color32,
    pub url_input: String,
    pub busy_url: bool,
    pub error: Option<String>,
    pub preview_tex: Option<TextureHandle>,
    pub dirty_tex: bool,
}

impl Default for SkinEditorState {
    fn default() -> Self {
        Self {
            open: false,
            account_id: String::new(),
            username: String::new(),
            skin_slim: false,
            image: generate_default_skin("Player"),
            view: SkinView::FaceZoom,
            tool: SkinTool::Brush,
            brush_color: VYNX_GREEN,
            url_input: String::new(),
            busy_url: false,
            error: None,
            preview_tex: None,
            dirty_tex: true,
        }
    }
}

impl SkinEditorState {
    pub fn open_for(
        &mut self,
        account_id: String,
        username: String,
        existing_path: Option<&str>,
        skin_slim: bool,
    ) {
        self.open = true;
        self.account_id = account_id;
        self.username = username.clone();
        self.skin_slim = skin_slim;
        self.image = existing_path
            .and_then(load_skin_rgba)
            .unwrap_or_else(|| generate_default_skin(&username));
        self.view = SkinView::FaceZoom;
        self.tool = SkinTool::Brush;
        self.url_input.clear();
        self.busy_url = false;
        self.error = None;
        self.dirty_tex = true;
    }

    pub fn set_loaded_image(&mut self, img: RgbaImage) {
        self.image = img;
        self.busy_url = false;
        self.error = None;
        self.dirty_tex = true;
    }

    pub fn render(&mut self, ctx: &egui::Context) -> SkinEditorAction {
        if !self.open {
            return SkinEditorAction::None;
        }

        if self.dirty_tex {
            self.rebuild_front_preview(ctx);
            self.dirty_tex = false;
        }

        let mut action = SkinEditorAction::None;
        let mut close_now = false;

        egui::Window::new(format!("OFFLINE SKIN EDITOR — {}", self.username))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(690.0, 485.0))
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(2.0_f32, VYNX_GREEN))
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                // Top Import Bar: Upload Local PNG | Download URL or Username
                Frame::new()
                    .fill(BG_INSET)
                    .stroke(Stroke::new(1.0_f32, BORDER_LINE))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if small_btn(ui, "Upload .PNG", true).clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("Minecraft Skin PNG", &["png", "jpg", "jpeg"])
                                    .pick_file()
                                {
                                    match crate::resource_packs::save_skin_from_file(
                                        &self.account_id,
                                        &path,
                                    ) {
                                        Ok((_saved, img)) => {
                                            self.image = img;
                                            self.error = None;
                                            self.dirty_tex = true;
                                        }
                                        Err(e) => self.error = Some(e),
                                    }
                                }
                            }
                            ui.add_space(6.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.url_input)
                                    .hint_text("Paste skin URL or MC username (e.g. Notch)...")
                                    .desired_width(350.0),
                            );
                            let dl_lbl = if self.busy_url { "Loading..." } else { "Load URL/Name" };
                            if small_btn(ui, dl_lbl, false).clicked() && !self.busy_url {
                                self.busy_url = true;
                                self.error = None;
                                action = SkinEditorAction::DownloadUrl {
                                    account_id: self.account_id.clone(),
                                    url_or_name: self.url_input.clone(),
                                };
                            }
                        });
                    });

                if let Some(ref err) = self.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).color(ERR_RED).size(10.5));
                }

                ui.add_space(10.0);

                // Main Split: Left Pixel Canvas | Right Tools + Character Preview
                ui.horizontal_top(|ui| {
                    // Left: Interactive Pixel Editor Canvas (320x320)
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if small_btn(ui, "Face (8x8)", self.view == SkinView::FaceZoom).clicked() {
                                self.view = SkinView::FaceZoom;
                            }
                            if small_btn(ui, "Hat Layer", self.view == SkinView::HatZoom).clicked() {
                                self.view = SkinView::HatZoom;
                            }
                            if small_btn(ui, "Full 64x64", self.view == SkinView::FullSheet).clicked() {
                                self.view = SkinView::FullSheet;
                            }
                        });
                        ui.add_space(6.0);

                        let canvas_size = 304.0;
                        let canvas_rect = ui.allocate_space(Vec2::splat(canvas_size)).1;
                        let resp = ui.interact(
                            canvas_rect,
                            ui.id().with("skin_canvas"),
                            Sense::click_and_drag(),
                        );

                        // Checkerboard background for transparent pixels
                        let p = ui.painter();
                        p.rect_filled(canvas_rect, CornerRadius::ZERO, BG_INSET);

                        let (ox, oy, gw, gh) = match self.view {
                            SkinView::FaceZoom => (8u32, 8u32, 8u32, 8u32),
                            SkinView::HatZoom => (40u32, 8u32, 8u32, 8u32),
                            SkinView::FullSheet => (0u32, 0u32, 64u32, 64u32),
                        };

                        let cell_w = canvas_size / (gw as f32);
                        let cell_h = canvas_size / (gh as f32);

                        // Paint interaction
                        if (resp.clicked() || resp.dragged()) && resp.interact_pointer_pos().is_some() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                if canvas_rect.contains(pos) {
                                    let gx = ((pos.x - canvas_rect.left()) / cell_w).floor() as i32;
                                    let gy = ((pos.y - canvas_rect.top()) / cell_h).floor() as i32;
                                    if gx >= 0 && gx < gw as i32 && gy >= 0 && gy < gh as i32 {
                                        let px = ox + gx as u32;
                                        let py = oy + gy as u32;
                                        match self.tool {
                                            SkinTool::Brush => {
                                                let c = self.brush_color;
                                                self.image.put_pixel(px, py, Rgba([c.r(), c.g(), c.b(), 255]));
                                                self.dirty_tex = true;
                                            }
                                            SkinTool::Eraser => {
                                                self.image.put_pixel(px, py, Rgba([0, 0, 0, 0]));
                                                self.dirty_tex = true;
                                            }
                                            SkinTool::Eyedropper => {
                                                let pix = self.image.get_pixel(px, py);
                                                if pix[3] > 0 {
                                                    self.brush_color = Color32::from_rgb(pix[0], pix[1], pix[2]);
                                                    self.tool = SkinTool::Brush;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Draw pixels
                        for y in 0..gh {
                            for x in 0..gw {
                                let r = Rect::from_min_size(
                                    canvas_rect.min + Vec2::new(x as f32 * cell_w, y as f32 * cell_h),
                                    Vec2::new(cell_w, cell_h),
                                );
                                // Subtle checker for Hat/FullSheet transparency
                                if self.view != SkinView::FaceZoom && (x + y) % 2 == 0 {
                                    p.rect_filled(r, CornerRadius::ZERO, Color32::from_rgb(14, 24, 12));
                                }
                                // In Hat view, show dimmed face underneath as reference
                                if self.view == SkinView::HatZoom {
                                    let base = self.image.get_pixel(8 + x, 8 + y);
                                    if base[3] > 0 {
                                        p.rect_filled(
                                            r,
                                            CornerRadius::ZERO,
                                            Color32::from_rgba_unmultiplied(base[0], base[1], base[2], 90),
                                        );
                                    }
                                }
                                let pix = self.image.get_pixel(ox + x, oy + y);
                                if pix[3] > 0 {
                                    p.rect_filled(
                                        r,
                                        CornerRadius::ZERO,
                                        Color32::from_rgba_unmultiplied(pix[0], pix[1], pix[2], pix[3]),
                                    );
                                }
                                if gw <= 8 {
                                    p.rect_stroke(
                                        r,
                                        CornerRadius::ZERO,
                                        Stroke::new(0.5_f32, Color32::from_rgba_unmultiplied(82, 165, 53, 55)),
                                        StrokeKind::Inside,
                                    );
                                }
                            }
                        }

                        p.rect_stroke(
                            canvas_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.5_f32, VYNX_GREEN),
                            StrokeKind::Inside,
                        );
                    });

                    ui.add_space(14.0);

                    // Right: Live Front Character Preview + Tools + Swatches
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("LIVE PREVIEW")
                                .font(FontId::new(10.5, FontFamily::Name("bold".into())))
                                .color(VYNX_GREEN_LIGHT),
                        );
                        ui.add_space(4.0);

                        Frame::new()
                            .fill(BG_INSET)
                            .stroke(Stroke::new(1.0_f32, BORDER_LINE))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(324.0);
                                ui.horizontal(|ui| {
                                    if let Some(ref tex) = self.preview_tex {
                                        ui.image((tex.id(), Vec2::new(88.0, 176.0)));
                                    }
                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new("MODEL").size(9.5).color(TEXT_MUTED));
                                        ui.horizontal(|ui| {
                                            if small_btn(ui, "Classic", !self.skin_slim).clicked() {
                                                self.skin_slim = false;
                                            }
                                            if small_btn(ui, "Slim", self.skin_slim).clicked() {
                                                self.skin_slim = true;
                                            }
                                        });
                                        ui.add_space(8.0);
                                        ui.label(RichText::new("TOOL").size(9.5).color(TEXT_MUTED));
                                        ui.horizontal(|ui| {
                                            if small_btn(ui, "Draw", self.tool == SkinTool::Brush).clicked() {
                                                self.tool = SkinTool::Brush;
                                            }
                                            if small_btn(ui, "Erase", self.tool == SkinTool::Eraser).clicked() {
                                                self.tool = SkinTool::Eraser;
                                            }
                                            if small_btn(ui, "Pick", self.tool == SkinTool::Eyedropper).clicked() {
                                                self.tool = SkinTool::Eyedropper;
                                            }
                                        });
                                        ui.add_space(8.0);
                                        ui.label(RichText::new("COLOR").size(9.5).color(TEXT_MUTED));
                                        ui.color_edit_button_srgba(&mut self.brush_color);
                                        ui.add_space(8.0);
                                        if small_btn(ui, "Reset Default", false).clicked() {
                                            self.image = generate_default_skin(&self.username);
                                            self.dirty_tex = true;
                                        }
                                    });
                                });
                            });

                        ui.add_space(8.0);
                        ui.label(RichText::new("QUICK PALETTE").size(9.5).color(TEXT_MUTED));
                        ui.add_space(4.0);
                        let swatches = [
                            VYNX_GREEN,
                            VYNX_GREEN_TOP,
                            Color32::from_rgb(38, 78, 25),
                            Color32::from_rgb(214, 171, 130),
                            Color32::from_rgb(235, 198, 162),
                            Color32::from_rgb(156, 108, 72),
                            Color32::from_rgb(46, 32, 22),
                            Color32::from_rgb(22, 22, 22),
                            Color32::from_rgb(245, 245, 245),
                            Color32::from_rgb(66, 135, 245),
                            Color32::from_rgb(224, 72, 82),
                            Color32::from_rgb(242, 196, 70),
                        ];
                        ui.horizontal_wrapped(|ui| {
                            for sw in swatches {
                                let sr = ui.allocate_space(Vec2::splat(22.0)).1;
                                let r = ui.interact(sr, ui.id().with(("sw", sw.r(), sw.g(), sw.b())), Sense::click());
                                ui.painter().rect_filled(sr, CornerRadius::ZERO, sw);
                                if self.brush_color == sw {
                                    ui.painter().rect_stroke(sr, CornerRadius::ZERO, Stroke::new(2.0_f32, Color32::WHITE), StrokeKind::Inside);
                                }
                                if r.clicked() {
                                    self.brush_color = sw;
                                    self.tool = SkinTool::Brush;
                                }
                            }
                        });

                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Applied locally via VynxLocalSkin resource pack when launching with this Offline Alt.")
                                .size(9.5)
                                .color(TEXT_MUTED),
                        );
                    });
                });

                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_btn(ui, "Save Skin", true).clicked() {
                        match save_skin_rgba(&self.account_id, &self.image) {
                            Ok(path) => {
                                action = SkinEditorAction::Saved {
                                    account_id: self.account_id.clone(),
                                    skin_path: path,
                                    skin_slim: self.skin_slim,
                                };
                                close_now = true;
                            }
                            Err(e) => self.error = Some(e),
                        }
                    }
                    if small_btn(ui, "Remove Skin", false).clicked() {
                        action = SkinEditorAction::Cleared {
                            account_id: self.account_id.clone(),
                        };
                        close_now = true;
                    }
                    if small_btn(ui, "Cancel", false).clicked() {
                        close_now = true;
                    }
                });
            });

        if close_now {
            self.open = false;
        }
        action
    }

    /// Renders a crisp 16x32 pixel front-body composite preview of the 64x64 Minecraft skin.
    fn rebuild_front_preview(&mut self, ctx: &egui::Context) {
        let mut out = vec![0u8; 16 * 32 * 4];
        let mut blit = |sx: u32, sy: u32, dx: u32, dy: u32, w: u32, h: u32, alpha_blend: bool| {
            for y in 0..h {
                for x in 0..w {
                    let p = self.image.get_pixel(sx + x, sy + y);
                    if p[3] == 0 {
                        continue;
                    }
                    let idx = (((dy + y) * 16 + (dx + x)) * 4) as usize;
                    if !alpha_blend || p[3] == 255 {
                        out[idx..idx + 4].copy_from_slice(&p.0);
                    } else {
                        let a = p[3] as f32 / 255.0;
                        for c in 0..3 {
                            out[idx + c] = (p[c] as f32 * a + out[idx + c] as f32 * (1.0 - a)) as u8;
                        }
                        out[idx + 3] = 255;
                    }
                }
            }
        };

        // Head (8x8) at (4, 0) + Hat overlay
        blit(8, 8, 4, 0, 8, 8, false);
        blit(40, 8, 4, 0, 8, 8, true);
        // Body (8x12) at (4, 8) + Jacket overlay
        blit(20, 20, 4, 8, 8, 12, false);
        blit(20, 36, 4, 8, 8, 12, true);
        // Right Arm (4x12) at (0, 8) + Sleeve overlay
        blit(44, 20, 0, 8, 4, 12, false);
        blit(44, 36, 0, 8, 4, 12, true);
        // Left Arm (4x12) at (12, 8) + Sleeve overlay
        blit(36, 52, 12, 8, 4, 12, false);
        blit(52, 52, 12, 8, 4, 12, true);
        // Right Leg (4x12) at (4, 20) + Pants overlay
        blit(4, 20, 4, 20, 4, 12, false);
        blit(4, 36, 4, 20, 4, 12, true);
        // Left Leg (4x12) at (8, 20) + Pants overlay
        blit(20, 52, 8, 20, 4, 12, false);
        blit(4, 52, 8, 20, 4, 12, true);

        let img = ColorImage::from_rgba_unmultiplied([16, 32], &out);
        self.preview_tex = Some(ctx.load_texture("skin_front_preview", img, TextureOptions::NEAREST));
    }
}

fn small_btn(ui: &mut Ui, label: &str, primary: bool) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(10.0).color(TEXT_MAIN))
            .fill(if primary { VYNX_GREEN } else { BG_CARD })
            .stroke(Stroke::new(1.0_f32, if primary { VYNX_GREEN_TOP } else { BORDER_LINE }))
            .corner_radius(CornerRadius::ZERO)
            .min_size(Vec2::new(0.0, 24.0)),
    )
}
