package vynx.agent;

import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;

public final class VynxHook {
    // Ornate Vynx Client In-Game Palette (inspired by pro Minecraft menu aesthetics + #52A535)
    static final int COL_VYNX_GREEN     = 0xFF459A30;
    static final int COL_VYNX_GREEN_HOV = 0xFF56B53D;
    static final int COL_VYNX_GREEN_HI  = 0xFF7ED962;
    static final int COL_VYNX_GREEN_SH  = 0xFF265C19;

    static final int COL_BTN_SLATE      = 0xFF444A44;
    static final int COL_BTN_SLATE_HI   = 0xFF666F66;
    static final int COL_BTN_SLATE_SH   = 0xFF262A26;
    static final int COL_BTN_DIS        = 0xFF2A2E2A;
    static final int COL_BTN_OUTLINE    = 0xFF101410;

    static final int COL_LOGO_BG        = 0xFF32B032;
    static final int COL_PANEL_BG       = 0xC60B0F0B;
    static final int COL_ORNAMENT       = 0xFFC8D8C4;
    static final int COL_ORNAMENT_INNER = 0xFF627A5E;

    static final int COL_MODAL_BG       = 0xF00C130C;
    static final int COL_CARD_BG        = 0xF5151E15;
    static final int COL_CARD_HOV       = 0xFA1E351B;
    static final int COL_VEIL           = 0xB8050905;

    static final int COL_WHITE          = 0xFFFFFFFF;
    static final int COL_SUB            = 0xFFC2D4BE;
    static final int COL_MUTED          = 0xFF8C9E88;
    static final int COL_CREDIT         = 0xFFE6F4E2;

    static volatile String uiMode = null; // "vynx", "vanilla", or null (ask)
    static volatile boolean showChoiceModal = false;
    private static volatile boolean modeLoaded = false;
    private static volatile boolean loggedInitInfo = false;
    private static volatile boolean loggedRenderErr = false;

    static final String LANG_CODE = System.getProperty("vynx.lang", "en").toLowerCase();
    static final boolean IS_VI = "vi".equals(LANG_CODE);
    static final boolean IS_ZH = "zh".equals(LANG_CODE);

    private static volatile int leftMouseBtnCode = -1; // -1 = unresolved (0 on GLFW, 1 on SDL3 MC 26.3+)

    static int resolveLeftMouseCode() {
        int cached = leftMouseBtnCode;
        if (cached >= 0) return cached;
        int code = 0;
        try {
            Class<?> ic = Class.forName("com.mojang.blaze3d.platform.InputConstants");
            Field f = ic.getField("MOUSE_BUTTON_LEFT");
            code = f.getInt(null);
        } catch (Throwable ignored) {
            code = 0;
        }
        leftMouseBtnCode = code;
        return code;
    }

    static boolean isLeftClick(int button) {
        return button == resolveLeftMouseCode();
    }

    static boolean isVynxMode() {
        ensureModeLoaded();
        return "vynx".equals(uiMode);
    }

    private static Object lastScreen = null;
    private static int cachedWidth = 427;
    private static int cachedHeight = 240;

    // Reflection caches (shared with VynxMultiplayerHook)
    static Field screenWidthField;
    static Field screenHeightField;
    static Field screenFontField;
    static List<Field> screenListFields;
    private static boolean screenMetaResolved = false;

    static Field widgetWidthField;
    static Field widgetHeightField;
    static Field widgetXField;
    static Field widgetYField;
    static Field widgetMsgField;
    static Field widgetActiveField;
    static Field widgetVisibleField;
    static Method compGetStringMethod;
    private static boolean widgetMetaResolved = false;

    // Render helper caches
    private static boolean renderMetaResolved = false;
    private static boolean isGuiGraphicsMode = false;
    static Method fillMethod;
    private static Method drawStringMethod;
    private static boolean drawStringTakesBool = false;
    private static boolean drawStringIsStatic = false;
    private static boolean drawStringIsOnFont = false;
    private static Method fontWidthMethod;
    private static Method flushOrStratumMethod = null;
    private static boolean flushMethodFailed = false;
    private static Object cachedEmptyComponent = null;
    private static boolean emptyCompResolved = false;
    private static Method ctxMouseXMethod;
    private static Method ctxMouseYMethod;
    private static Field ctxMouseXField;
    private static Field ctxMouseYField;
    private static boolean ctxMouseResolved = false;

    private static final Map<Object, int[]> originalBounds = new IdentityHashMap<Object, int[]>();
    private static final List<WidgetEntry> trackedWidgets = new ArrayList<WidgetEntry>();

    private static int dockX, dockY, dockW, dockH;
    private static boolean hasDock = false;

    private static final class WidgetEntry {
        final Object widget;
        final int origX, origY, origW, origH;
        final String role; // sp, mp, realms, options, quit, icon, other
        final Object origMessage;
        final String cachedLabel;

        WidgetEntry(Object w, int x, int y, int width, int height, String role, Object origMessage, String cachedLabel) {
            this.widget = w;
            this.origX = x;
            this.origY = y;
            this.origW = width;
            this.origH = height;
            this.role = role;
            this.origMessage = origMessage;
            this.cachedLabel = cachedLabel;
        }
    }

    private static File modeFile() {
        String customDir = System.getProperty("vynx.gamedir", "");
        File dir = customDir.isEmpty() ? new File(".") : new File(customDir);
        return new File(dir, "vynx_ui_mode.txt");
    }

    static void ensureModeLoaded() {
        if (modeLoaded) return;
        modeLoaded = true;
        try {
            File f = modeFile();
            if (f.exists()) {
                String content = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).trim().toLowerCase();
                if ("vynx".equals(content) || "vanilla".equals(content)) {
                    uiMode = content;
                    showChoiceModal = false;
                    return;
                }
            }
        } catch (Throwable ignored) {
        }
        uiMode = null;
        showChoiceModal = true;
    }

    static void saveMode(String mode) {
        uiMode = mode;
        showChoiceModal = false;
        try {
            File f = modeFile();
            if (f.getParentFile() != null) f.getParentFile().mkdirs();
            Files.write(f.toPath(), mode.getBytes(StandardCharsets.UTF_8));
        } catch (Throwable ignored) {
        }
    }

    public static void onTitleInit(Object screen) {
        try {
            ensureModeLoaded();
            resolveScreenMeta(screen);
            cachedWidth = getInt(screen, screenWidthField, 427);
            cachedHeight = getInt(screen, screenHeightField, 240);
            lastScreen = screen;

            collectWidgets(screen);
            if ("vynx".equals(uiMode)) {
                applyVynxLayout();
            } else {
                restoreVanillaLayout();
            }
            if (!loggedInitInfo) {
                loggedInitInfo = true;
                String sampleLbl = trackedWidgets.isEmpty() ? "" : getWidgetLabel(trackedWidgets.get(0).widget);
                System.out.println("[VYNX-INGAME] TitleInit OK: " + cachedWidth + "x" + cachedHeight
                        + " widgets=" + trackedWidgets.size()
                        + " firstLabel='" + sampleLbl + "'"
                        + " mode=" + uiMode + " modal=" + showChoiceModal);
            }
        } catch (Throwable t) {
            System.err.println("[VYNX-INGAME] onTitleInit error: " + t);
            t.printStackTrace();
        }
    }

    static int[] extractCtxMouse(Object ctx) {
        int mx = -1;
        int my = -1;
        try {
            if (ctx != null) {
                if (!ctxMouseResolved) {
                    ctxMouseResolved = true;
                    Class<?> cls = ctx.getClass();
                    try {
                        ctxMouseXMethod = cls.getMethod("mouseX");
                        ctxMouseXMethod.setAccessible(true);
                    } catch (Throwable ignored) {}
                    try {
                        ctxMouseYMethod = cls.getMethod("mouseY");
                        ctxMouseYMethod.setAccessible(true);
                    } catch (Throwable ignored) {}
                    if (ctxMouseXMethod == null || ctxMouseYMethod == null) {
                        try {
                            ctxMouseXField = cls.getDeclaredField("mouseX");
                            ctxMouseXField.setAccessible(true);
                            ctxMouseYField = cls.getDeclaredField("mouseY");
                            ctxMouseYField.setAccessible(true);
                        } catch (Throwable ignored) {}
                    }
                }
                if (ctxMouseXMethod != null && ctxMouseYMethod != null) {
                    mx = ((Integer) ctxMouseXMethod.invoke(ctx)).intValue();
                    my = ((Integer) ctxMouseYMethod.invoke(ctx)).intValue();
                } else if (ctxMouseXField != null && ctxMouseYField != null) {
                    mx = ctxMouseXField.getInt(ctx);
                    my = ctxMouseYField.getInt(ctx);
                }
            }
        } catch (Throwable ignored) {
        }
        return new int[]{mx, my};
    }

    public static void onTitleRenderSingle(Object screen, Object ctx) {
        int[] m = extractCtxMouse(ctx);
        onTitleRender(screen, ctx, m[0], m[1], 0.0f);
    }

    public static void onTitleRender(Object screen, Object ctx, int mouseX, int mouseY, float delta) {
        try {
            if (screen != lastScreen) {
                onTitleInit(screen);
            }
            resolveRenderMeta(screen, ctx);
            if (fillMethod == null) return;

            int sw = getInt(screen, screenWidthField, cachedWidth);
            int sh = getInt(screen, screenHeightField, cachedHeight);
            cachedWidth = sw;
            cachedHeight = sh;

            Object font = screenFontField != null ? screenFontField.get(screen) : null;

            // Flush previous vanilla BufferSource / bump GuiRenderState stratum so our opaque fills
            // ALWAYS draw strictly ON TOP of vanilla textures and vanilla text (zero bleed-through!).
            flushOrNextStratum(ctx);

            // Always draw "Vynx Client, made by Ivyn" cleanly right above the bottom-right Mojang copyright!
            String credit = "Vynx Client, made by Ivyn";
            int cw = textWidth(font, credit);
            drawText(ctx, font, credit, sw - cw - 2, sh - 20, COL_CREDIT);

            if ("vynx".equals(uiMode)) {
                renderOrnateVynxMenu(ctx, font, sw, sh, mouseX, mouseY);
            }

            if (!showChoiceModal) {
                renderSwitcherPill(ctx, font, sw, mouseX, mouseY);
            } else {
                renderChoiceModal(ctx, font, sw, sh, mouseX, mouseY);
            }
        } catch (Throwable t) {
            if (!loggedRenderErr) {
                loggedRenderErr = true;
                System.err.println("[VYNX-INGAME] onTitleRender error: " + t);
                t.printStackTrace();
            }
        }
    }

    static double[] extractModernClick(Object mouseEvent) {
        double mx = -1, my = -1;
        boolean left = false;
        try {
            if (mouseEvent != null) {
                Class<?> cls = mouseEvent.getClass();
                boolean gotXY = false;
                try {
                    Method xm = cls.getMethod("x");
                    Method ym = cls.getMethod("y");
                    xm.setAccessible(true);
                    ym.setAccessible(true);
                    mx = ((Double) xm.invoke(mouseEvent)).doubleValue();
                    my = ((Double) ym.invoke(mouseEvent)).doubleValue();
                    gotXY = true;
                } catch (Throwable ignored) {}
                if (!gotXY) {
                    int doublesFound = 0;
                    for (Field f : cls.getDeclaredFields()) {
                        if (Modifier.isStatic(f.getModifiers())) continue;
                        f.setAccessible(true);
                        if (f.getType() == double.class) {
                            if (doublesFound == 0) mx = f.getDouble(mouseEvent);
                            else if (doublesFound == 1) my = f.getDouble(mouseEvent);
                            doublesFound++;
                        }
                    }
                }
                boolean foundBtn = false;
                try {
                    Method lm = cls.getMethod("isLeftMouse");
                    lm.setAccessible(true);
                    left = ((Boolean) lm.invoke(mouseEvent)).booleanValue();
                    foundBtn = true;
                } catch (Throwable ignored) {}
                if (!foundBtn) {
                    int btn = -1;
                    try {
                        Method bm = cls.getMethod("button");
                        bm.setAccessible(true);
                        btn = ((Integer) bm.invoke(mouseEvent)).intValue();
                        foundBtn = true;
                    } catch (Throwable ignored) {}
                    if (!foundBtn) {
                        try {
                            Method im = cls.getMethod("input");
                            im.setAccessible(true);
                            btn = ((Integer) im.invoke(mouseEvent)).intValue();
                            foundBtn = true;
                        } catch (Throwable ignored) {}
                    }
                    if (!foundBtn) {
                        for (Method m : cls.getDeclaredMethods()) {
                            if (m.getParameterCount() == 0 && m.getReturnType() == int.class
                                    && !m.getName().equals("hashCode") && !m.getName().equals("modifiers")) {
                                m.setAccessible(true);
                                int val = ((Integer) m.invoke(mouseEvent)).intValue();
                                if (val >= 0 && val <= 7) {
                                    btn = val;
                                    foundBtn = true;
                                    break;
                                }
                            }
                        }
                    }
                    left = foundBtn && isLeftClick(btn);
                }
            }
        } catch (Throwable ignored) {
        }
        return new double[]{mx, my, left ? 1.0 : 0.0};
    }

    public static boolean onTitleClickClassic(Object screen, double mx, double my, int button) {
        return handleMouseClick(screen, mx, my, isLeftClick(button));
    }

    public static boolean onTitleClickModern(Object screen, Object mouseEvent, boolean doubleClick) {
        double[] c = extractModernClick(mouseEvent);
        return handleMouseClick(screen, c[0], c[1], c[2] > 0.5);
    }

    private static boolean handleMouseClick(Object screen, double mx, double my, boolean isLeft) {
        if (!isLeft) return showChoiceModal;
        int sw = cachedWidth;
        int sh = cachedHeight;

        if (showChoiceModal) {
            int mw = Math.min(346, sw - 24);
            int mh = 186;
            int ml = (sw - mw) / 2;
            int mt = (sh - mh) / 2;
            int gap = 12;
            int cw = (mw - 28 - gap) / 2;
            int ch = 92;
            int cy = mt + 58;
            int c1x = ml + 14;
            int c2x = c1x + cw + gap;

            if (inRect(mx, my, c1x, cy, cw, ch)) {
                saveMode("vynx");
                applyVynxLayout();
                return true;
            }
            if (inRect(mx, my, c2x, cy, cw, ch)) {
                saveMode("vanilla");
                restoreVanillaLayout();
                return true;
            }
            return true;
        }

        int pillW = IS_VI ? 92 : (IS_ZH ? 72 : 80);
        int pillH = 20;
        int pillX = sw - pillW - 10;
        int pillY = 10;
        if (inRect(mx, my, pillX, pillY, pillW, pillH)) {
            showChoiceModal = true;
            return true;
        }
        return false;
    }

    /**
     * Renders the ornate bottom-left Minecraft menu frame inspired by classic modded/client menus:
     * clean full-bleed panorama, dark translucent framed panel with pixel corner flourishes,
     * vibrant Vynx green primary button + sleek beveled slate buttons that light up green on hover!
     */
    private static void renderOrnateVynxMenu(Object ctx, Object font, int sw, int sh, int mx, int my) {
        if (hasDock) {
            // Outer dark translucent panel backdrop
            fill(ctx, dockX - 3, dockY - 3, dockX + dockW + 3, dockY + dockH + 3, 0xA8050805);
            fill(ctx, dockX, dockY, dockX + dockW, dockY + dockH, COL_PANEL_BG);

            // Crisp ornate double border
            drawRectOutline(ctx, dockX, dockY, dockW, dockH, 1, COL_ORNAMENT);
            drawRectOutline(ctx, dockX + 3, dockY + 3, dockW - 6, dockH - 6, 1, COL_ORNAMENT_INNER);

            // Classic Greek-key / pixel scroll corner flourishes on all 4 corners!
            drawCornerFlourish(ctx, dockX, dockY, 1, 1);
            drawCornerFlourish(ctx, dockX + dockW - 1, dockY, -1, 1);
            drawCornerFlourish(ctx, dockX, dockY + dockH - 1, 1, -1);
            drawCornerFlourish(ctx, dockX + dockW - 1, dockY + dockH - 1, -1, -1);
        }

        for (WidgetEntry e : trackedWidgets) {
            if (!isWidgetVisible(e.widget)) continue;
            int wx = getInt(e.widget, widgetXField, e.origX);
            int wy = getInt(e.widget, widgetYField, e.origY);
            int ww = getInt(e.widget, widgetWidthField, e.origW);
            int wh = getInt(e.widget, widgetHeightField, e.origH);

            boolean active = isWidgetActive(e.widget);
            boolean hov = active && !showChoiceModal && inRect(mx, my, wx, wy, ww, wh);

            if ("icon".equals(e.role)) {
                // Keep vanilla Language / Accessibility icon intact, just add a crisp border
                drawRectOutline(ctx, wx, wy, ww, wh, 1, hov ? COL_VYNX_GREEN_HI : COL_ORNAMENT_INNER);
                continue;
            }

            boolean isPrimary = "sp".equals(e.role);
            int body, hi, shd;
            if (!active) {
                body = COL_BTN_DIS;
                hi = 0xFF393E39;
                shd = 0xFF181B18;
            } else if (isPrimary || hov) {
                body = hov ? COL_VYNX_GREEN_HOV : COL_VYNX_GREEN;
                hi = COL_VYNX_GREEN_HI;
                shd = COL_VYNX_GREEN_SH;
            } else {
                body = COL_BTN_SLATE;
                hi = COL_BTN_SLATE_HI;
                shd = COL_BTN_SLATE_SH;
            }

            // 100% OPAQUE crisp 3D beveled Minecraft-style button (zero bleed-through!)
            fill(ctx, wx, wy, wx + ww, wy + wh, COL_BTN_OUTLINE);
            fill(ctx, wx + 1, wy + 1, wx + ww - 1, wy + wh - 1, body);
            // Top & left crisp highlight bevel
            fill(ctx, wx + 1, wy + 1, wx + ww - 1, wy + 2, hi);
            fill(ctx, wx + 1, wy + 1, wx + 2, wy + wh - 2, hi);
            // Bottom & right crisp depth shadow bevel
            fill(ctx, wx + 1, wy + wh - 3, wx + ww - 1, wy + wh - 1, shd);
            fill(ctx, wx + ww - 2, wy + 2, wx + ww - 1, wy + wh - 1, shd);

            String label = (e.cachedLabel != null && !e.cachedLabel.isEmpty()) ? e.cachedLabel : getWidgetLabel(e.widget);
            if (label != null && !label.isEmpty()) {
                int tw = textWidth(font, label);
                int tx = wx + (ww - tw) / 2;
                int ty = wy + (wh - 8) / 2;
                int tc = !active ? COL_MUTED : COL_WHITE;
                drawText(ctx, font, label, tx, ty, tc);
            }
        }
    }

    /** Draws a sharp 9x9 pixel corner ornament (Greek-key flourish) at (cx, cy) growing along (dx, dy). */
    static void drawCornerFlourish(Object ctx, int cx, int cy, int dx, int dy) {
        // Outer L-corner (9px)
        drawPixelLine(ctx, cx, cy, cx + dx * 8, cy, COL_ORNAMENT);
        drawPixelLine(ctx, cx, cy, cx, cy + dy * 8, COL_ORNAMENT);
        // Inner spiral hook
        drawPixelLine(ctx, cx + dx * 3, cy + dy * 3, cx + dx * 8, cy + dy * 3, COL_ORNAMENT);
        drawPixelLine(ctx, cx + dx * 3, cy + dy * 3, cx + dx * 3, cy + dy * 8, COL_ORNAMENT);
        drawPixelLine(ctx, cx + dx * 6, cy + dy * 6, cx + dx * 8, cy + dy * 6, COL_VYNX_GREEN_HI);
        drawPixelLine(ctx, cx + dx * 6, cy + dy * 6, cx + dx * 6, cy + dy * 8, COL_VYNX_GREEN_HI);
    }

    private static void drawPixelLine(Object ctx, int x1, int y1, int x2, int y2, int col) {
        int minX = Math.min(x1, x2);
        int maxX = Math.max(x1, x2) + 1;
        int minY = Math.min(y1, y2);
        int maxY = Math.max(y1, y2) + 1;
        fill(ctx, minX, minY, maxX, maxY, col);
    }

    private static void renderSwitcherPill(Object ctx, Object font, int sw, int mx, int my) {
        int pillW = IS_VI ? 92 : (IS_ZH ? 72 : 80);
        int pillH = 20;
        int pillX = sw - pillW - 10;
        int pillY = 10;
        boolean hov = inRect(mx, my, pillX, pillY, pillW, pillH);
        fill(ctx, pillX, pillY, pillX + pillW, pillY + pillH, hov ? 0xE81C3418 : 0xB80A0F0A);
        drawRectOutline(ctx, pillX, pillY, pillW, pillH, 1, hov ? COL_VYNX_GREEN_HI : COL_ORNAMENT_INNER);
        drawUserVLogo(ctx, pillX + 4, pillY + 4, 12);
        String txt = IS_VI ? "Đổi giao diện" : (IS_ZH ? "切换界面" : "Switch UI");
        drawText(ctx, font, txt, pillX + 20, pillY + 6, COL_WHITE);
    }

    private static void renderChoiceModal(Object ctx, Object font, int sw, int sh, int mx, int my) {
        fill(ctx, 0, 0, sw, sh, COL_VEIL);

        int mw = Math.min(346, sw - 24);
        int mh = 186;
        int ml = (sw - mw) / 2;
        int mt = (sh - mh) / 2;

        fill(ctx, ml - 2, mt - 2, ml + mw + 2, mt + mh + 2, 0xCC030603);
        fill(ctx, ml, mt, ml + mw, mt + mh, COL_MODAL_BG);
        drawRectOutline(ctx, ml, mt, mw, mh, 2, COL_VYNX_GREEN);
        fill(ctx, ml, mt, ml + mw, mt + 3, COL_VYNX_GREEN_HI);

        drawUserVLogo(ctx, ml + 14, mt + 13, 24);
        drawText(ctx, font, "VYNX CLIENT", ml + 46, mt + 15, COL_WHITE);
        String sub = IS_VI
                ? "Chọn giao diện bạn muốn dùng trong game"
                : (IS_ZH ? "选择您想在 Minecraft 中使用的界面" : "Choose your in-game Title Screen UI");
        drawText(ctx, font, sub, ml + 46, mt + 27, COL_SUB);

        fill(ctx, ml + 14, mt + 46, ml + mw - 14, mt + 47, COL_ORNAMENT_INNER);

        int gap = 12;
        int cw = (mw - 28 - gap) / 2;
        int ch = 92;
        int cy = mt + 58;
        int c1x = ml + 14;
        int c2x = c1x + cw + gap;

        // Card 1: Vynx Client UI
        boolean hov1 = inRect(mx, my, c1x, cy, cw, ch);
        fill(ctx, c1x, cy, c1x + cw, cy + ch, hov1 ? COL_CARD_HOV : COL_CARD_BG);
        drawRectOutline(ctx, c1x, cy, cw, ch, hov1 ? 2 : 1, hov1 ? COL_VYNX_GREEN_HI : COL_VYNX_GREEN);
        fill(ctx, c1x, cy, c1x + cw, cy + 3, COL_VYNX_GREEN);

        int px1 = c1x + 12, py1 = cy + 12, pw = cw - 24, ph = 42;
        fill(ctx, px1, py1, px1 + pw, py1 + ph, 0xFF141B14);
        drawRectOutline(ctx, px1, py1, pw, ph, 1, COL_ORNAMENT_INNER);
        fill(ctx, px1 + pw / 2 - 22, py1 + 5, px1 + pw / 2 + 22, py1 + 10, 0xFFD8E4D4);
        // Mini ornate bottom-left frame with green top button + slate buttons!
        fill(ctx, px1 + 4, py1 + 15, px1 + 52, py1 + 39, 0xDD0B100B);
        drawRectOutline(ctx, px1 + 4, py1 + 15, 48, 24, 1, COL_ORNAMENT);
        fill(ctx, px1 + 7, py1 + 18, px1 + 49, py1 + 22, COL_VYNX_GREEN);
        fill(ctx, px1 + 7, py1 + 24, px1 + 49, py1 + 28, COL_BTN_SLATE);
        fill(ctx, px1 + 7, py1 + 30, px1 + 49, py1 + 34, COL_BTN_SLATE);

        String t1 = "Vynx Client UI";
        String d1 = IS_VI ? "Menu góc trái • Phong cách Vynx" : (IS_ZH ? "左下角精美菜单 • Vynx 风格" : "Ornate bottom-left menu");
        drawText(ctx, font, t1, c1x + (cw - textWidth(font, t1)) / 2, cy + 61, COL_VYNX_GREEN_HI);
        drawText(ctx, font, d1, c1x + (cw - textWidth(font, d1)) / 2, cy + 74, COL_SUB);

        // Card 2: Minecraft Original
        boolean hov2 = inRect(mx, my, c2x, cy, cw, ch);
        fill(ctx, c2x, cy, c2x + cw, cy + ch, hov2 ? 0xFA222922 : 0xF5131713);
        drawRectOutline(ctx, c2x, cy, cw, ch, hov2 ? 2 : 1, hov2 ? COL_WHITE : COL_ORNAMENT_INNER);
        fill(ctx, c2x, cy, c2x + cw, cy + 3, 0xFF707A70);

        int px2 = c2x + 12, py2 = cy + 12;
        fill(ctx, px2, py2, px2 + pw, py2 + ph, 0xFF1A1E1A);
        drawRectOutline(ctx, px2, py2, pw, ph, 1, 0xFF555E54);
        fill(ctx, px2 + pw / 2 - 22, py2 + 5, px2 + pw / 2 + 22, py2 + 10, 0xFFD0D0D0);
        fill(ctx, px2 + pw / 2 - 24, py2 + 16, px2 + pw / 2 + 24, py2 + 21, 0xFF7A7A7A);
        fill(ctx, px2 + pw / 2 - 24, py2 + 23, px2 + pw / 2 + 24, py2 + 28, 0xFF7A7A7A);
        fill(ctx, px2 + pw / 2 - 24, py2 + 30, px2 + pw / 2 - 2, py2 + 35, 0xFF6A6A6A);
        fill(ctx, px2 + pw / 2 + 2, py2 + 30, px2 + pw / 2 + 24, py2 + 35, 0xFF6A6A6A);

        String t2 = IS_VI ? "Minecraft Gốc" : (IS_ZH ? "原版 Minecraft" : "Minecraft Original");
        String d2 = IS_VI ? "Giao diện mặc định" : (IS_ZH ? "经典默认主界面" : "Classic vanilla menu");
        drawText(ctx, font, t2, c2x + (cw - textWidth(font, t2)) / 2, cy + 61, COL_WHITE);
        drawText(ctx, font, d2, c2x + (cw - textWidth(font, d2)) / 2, cy + 74, COL_SUB);

        String hint = IS_VI
                ? "Có thể đổi lại bất kỳ lúc nào ở nút góc trên phải"
                : (IS_ZH ? "随时可通过右上角按钮切换界面" : "You can switch anytime using the top-right button");
        drawText(ctx, font, hint, ml + (mw - textWidth(font, hint)) / 2, mt + mh - 18, COL_MUTED);
    }

    /** Draws the user's exact white stepped pixel V on vivid green tile. */
    static void drawUserVLogo(Object ctx, int x, int y, int size) {
        fill(ctx, x, y, x + size, y + size, COL_LOGO_BG);
        int pad = Math.max(2, size / 7);
        int inner = size - pad * 2;
        if (inner < 5) return;
        float u = inner / 7.0f;
        fill(ctx, x + pad, y + pad, x + pad + Math.round(2 * u), y + pad + Math.round(3.4f * u), COL_WHITE);
        fill(ctx, x + pad + Math.round(5 * u), y + pad, x + pad + inner, y + pad + Math.round(3.4f * u), COL_WHITE);
        fill(ctx, x + pad + Math.round(1.1f * u), y + pad + Math.round(3.2f * u), x + pad + Math.round(3.0f * u), y + pad + Math.round(5.3f * u), COL_WHITE);
        fill(ctx, x + pad + Math.round(4.0f * u), y + pad + Math.round(3.2f * u), x + pad + Math.round(5.9f * u), y + pad + Math.round(5.3f * u), COL_WHITE);
        fill(ctx, x + pad + Math.round(2.3f * u), y + pad + Math.round(5.0f * u), x + pad + Math.round(4.7f * u), y + pad + inner, COL_WHITE);
    }

    static void drawRectOutline(Object ctx, int x, int y, int w, int h, int t, int col) {
        fill(ctx, x, y, x + w, y + t, col);
        fill(ctx, x, y + h - t, x + w, y + h, col);
        fill(ctx, x, y, x + t, y + h, col);
        fill(ctx, x + w - t, y, x + w, y + h, col);
    }

    static boolean inRect(double mx, double my, int x, int y, int w, int h) {
        return mx >= x && mx <= x + w && my >= y && my <= y + h;
    }

    // -------------------------------------------------------------------------
    // Widget Discovery & Ornate Bottom-Left Layout
    // -------------------------------------------------------------------------

    private static void collectWidgets(Object screen) {
        trackedWidgets.clear();
        originalBounds.clear();
        hasDock = false;
        if (screenListFields == null) return;

        IdentityHashMap<Object, Boolean> seen = new IdentityHashMap<Object, Boolean>();
        List<Object> candidates = new ArrayList<Object>();

        for (Field lf : screenListFields) {
            try {
                Object val = lf.get(screen);
                if (!(val instanceof List)) continue;
                List<?> list = (List<?>) val;
                for (Object item : list) {
                    if (item == null || seen.containsKey(item)) continue;
                    if (looksLikeWidget(item)) {
                        seen.put(item, Boolean.TRUE);
                        candidates.add(item);
                    }
                }
            } catch (Throwable ignored) {
            }
        }

        if (candidates.isEmpty()) return;
        resolveWidgetMeta(candidates);
        if (widgetXField == null || widgetYField == null || widgetWidthField == null || widgetHeightField == null) {
            return;
        }

        for (Object w : candidates) {
            int x = getInt(w, widgetXField, 0);
            int y = getInt(w, widgetYField, 0);
            int ww = getInt(w, widgetWidthField, 0);
            int wh = getInt(w, widgetHeightField, 0);
            if (wh < 14 || wh > 34 || ww < 14) continue;
            if (ww > 220 && y > cachedHeight - 16) continue;

            String role = classifyWidget(w, ww, wh);
            Object origMsg = getWidgetMessageObj(w);
            String cachedLbl = getWidgetLabel(w);
            originalBounds.put(w, new int[]{x, y, ww, wh});
            trackedWidgets.add(new WidgetEntry(w, x, y, ww, wh, role, origMsg, cachedLbl));
        }

        Collections.sort(trackedWidgets, new Comparator<WidgetEntry>() {
            @Override
            public int compare(WidgetEntry a, WidgetEntry b) {
                int dy = Integer.compare(a.origY, b.origY);
                return dy != 0 ? dy : Integer.compare(a.origX, b.origX);
            }
        });
    }

    private static String classifyWidget(Object w, int ww, int wh) {
        if (ww <= 28 && wh <= 28) return "icon";
        String raw = getWidgetRawDebug(w).toLowerCase();
        String txt = getWidgetLabel(w).toLowerCase();
        if (raw.contains("singleplayer") || txt.contains("singleplayer") || txt.contains("chơi đơn")) return "sp";
        if (raw.contains("multiplayer") || txt.contains("multiplayer") || txt.contains("chơi mạng")) return "mp";
        if (raw.contains("menu.online") || raw.contains("realms") || txt.contains("realms")) return "realms";
        if (raw.contains("menu.options") || txt.contains("options") || txt.contains("tùy chọn")) return "options";
        if (raw.contains("menu.quit") || txt.contains("quit") || txt.contains("thoát")) return "quit";
        return "other";
    }

    private static void applyVynxLayout() {
        if (trackedWidgets.isEmpty()) return;

        List<WidgetEntry> primary = new ArrayList<WidgetEntry>();
        WidgetEntry optBtn = null;
        WidgetEntry quitBtn = null;
        List<WidgetEntry> icons = new ArrayList<WidgetEntry>();

        for (WidgetEntry e : trackedWidgets) if ("sp".equals(e.role)) primary.add(e);
        for (WidgetEntry e : trackedWidgets) if ("mp".equals(e.role)) primary.add(e);
        for (WidgetEntry e : trackedWidgets) if ("realms".equals(e.role)) primary.add(e);
        for (WidgetEntry e : trackedWidgets) if ("other".equals(e.role)) primary.add(e);
        for (WidgetEntry e : trackedWidgets) {
            if ("options".equals(e.role)) optBtn = e;
            else if ("quit".equals(e.role)) quitBtn = e;
            else if ("icon".equals(e.role)) icons.add(e);
        }

        // Responsive scaling so the ornate bottom-left menu NEVER overlaps the Minecraft logo,
        // bottom-left version text, or bottom-right copyright text even on small/narrow windows!
        boolean compactH = cachedHeight < 255;
        boolean tinyH = cachedHeight < 215;
        int colW = Math.min(166, Math.max(122, cachedWidth / 3 + 12));
        int btnH = tinyH ? 16 : (compactH ? 18 : 21);
        int optH = tinyH ? 16 : (compactH ? 18 : 20);
        int gapY = tinyH ? 3 : (compactH ? 4 : 6);
        int padX = tinyH ? 8 : (compactH ? 10 : 12);
        int padY = tinyH ? 8 : (compactH ? 9 : 12);
        int startX = cachedWidth < 380 ? 18 : 34;

        boolean hasBottomPair = (optBtn != null || quitBtn != null);
        int rows = primary.size() + (hasBottomPair ? 1 : 0);
        if (rows == 0) return;

        int stackH = primary.size() * (btnH + gapY) + (hasBottomPair ? optH : -gapY);
        int bottomMargin = tinyH ? 20 : (compactH ? 24 : 32);
        int minSafeTop = Math.max(tinyH ? 52 : 68, (int) (cachedHeight * 0.34f));
        int desiredTop = cachedHeight - bottomMargin - stackH;
        int topY = Math.max(minSafeTop, desiredTop);
        // Ensure dock bottom always stays cleanly above the bottom version line
        int maxDockBottom = cachedHeight - 14;
        if (topY + stackH + padY > maxDockBottom) {
            topY = Math.max(46, maxDockBottom - stackH - padY);
        }

        dockX = startX - padX;
        dockY = topY - padY;
        dockW = colW + padX * 2;
        dockH = stackH + padY * 2;
        hasDock = true;

        int y = topY;
        for (WidgetEntry e : primary) {
            setBounds(e.widget, startX, y, colW, btnH);
            silenceWidgetLabel(e.widget);
            y += btnH + gapY;
        }

        if (hasBottomPair) {
            int halfW = (colW - 6) / 2;
            if (optBtn != null && quitBtn != null) {
                setBounds(optBtn.widget, startX, y, halfW, optH);
                setBounds(quitBtn.widget, startX + halfW + 6, y, colW - halfW - 6, optH);
                silenceWidgetLabel(optBtn.widget);
                silenceWidgetLabel(quitBtn.widget);
            } else if (optBtn != null) {
                setBounds(optBtn.widget, startX, y, colW, optH);
                silenceWidgetLabel(optBtn.widget);
            } else if (quitBtn != null) {
                setBounds(quitBtn.widget, startX, y, colW, optH);
                silenceWidgetLabel(quitBtn.widget);
            }
        }

        // Place Language & Accessibility icon buttons cleanly where they NEVER touch bottom-right copyright!
        int iconsTotalW = icons.size() * 24;
        int rightTextReserve = 175;
        if (dockX + dockW + 10 + iconsTotalW < cachedWidth - rightTextReserve) {
            // Wide screen: right beside bottom of dock
            int ix = dockX + dockW + 10;
            int iy = dockY + dockH - 20;
            for (WidgetEntry ic : icons) {
                setBounds(ic.widget, ix, iy, 20, 20);
                ix += 24;
            }
        } else {
            // Small/narrow screen: neatly tucked at top-left so zero collision with copyright!
            int ix = 10;
            int iy = 10;
            for (WidgetEntry ic : icons) {
                setBounds(ic.widget, ix, iy, 20, 20);
                ix += 24;
            }
        }
    }

    private static void restoreVanillaLayout() {
        hasDock = false;
        for (WidgetEntry e : trackedWidgets) {
            int[] orig = originalBounds.get(e.widget);
            if (orig != null) {
                setBounds(e.widget, orig[0], orig[1], orig[2], orig[3]);
            }
            if (!"icon".equals(e.role)) {
                restoreWidgetLabel(e.widget, e.origMessage);
            }
        }
    }

    static Object getWidgetMessageObj(Object w) {
        if (widgetMsgField == null || w == null) return null;
        try { return widgetMsgField.get(w); } catch (Throwable t) { return null; }
    }

    static void silenceWidgetLabel(Object w) {
        if (widgetMsgField == null || w == null) return;
        Object empty = getEmptyComponent(widgetMsgField.getType());
        if (empty != null) {
            try { widgetMsgField.set(w, empty); } catch (Throwable ignored) {}
        }
    }

    static void restoreWidgetLabel(Object w, Object origMsg) {
        if (widgetMsgField == null || w == null || origMsg == null) return;
        try { widgetMsgField.set(w, origMsg); } catch (Throwable ignored) {}
    }

    private static Object getEmptyComponent(Class<?> compType) {
        if (emptyCompResolved) return cachedEmptyComponent;
        emptyCompResolved = true;
        if (compType == null) return null;
        // 1. Try static empty() / literal("") methods on Component interface/class
        try {
            for (Method m : compType.getMethods()) {
                if (!Modifier.isStatic(m.getModifiers())) continue;
                if (!compType.isAssignableFrom(m.getReturnType())) continue;
                if (m.getParameterCount() == 0) {
                    String mn = m.getName();
                    if ("empty".equals(mn) || "h".equals(mn) || "i".equals(mn)) {
                        try {
                            m.setAccessible(true);
                            Object res = m.invoke(null);
                            if (res != null && isEmptyComponentResult(res)) {
                                cachedEmptyComponent = res;
                                return res;
                            }
                        } catch (Throwable ignored) {}
                    }
                }
            }
            // Fallback: try any static 0-arg or 1-String-arg factory returning Component whose getString() is ""
            for (Method m : compType.getMethods()) {
                if (!Modifier.isStatic(m.getModifiers())) continue;
                if (!compType.isAssignableFrom(m.getReturnType())) continue;
                if (m.getParameterCount() == 0) {
                    try {
                        m.setAccessible(true);
                        Object res = m.invoke(null);
                        if (res != null && isEmptyComponentResult(res)) {
                            cachedEmptyComponent = res;
                            return res;
                        }
                    } catch (Throwable ignored) {}
                }
            }
            for (Method m : compType.getMethods()) {
                if (!Modifier.isStatic(m.getModifiers())) continue;
                if (!compType.isAssignableFrom(m.getReturnType())) continue;
                if (m.getParameterCount() == 1 && m.getParameterTypes()[0] == String.class) {
                    try {
                        m.setAccessible(true);
                        Object res = m.invoke(null, "");
                        if (res != null && isEmptyComponentResult(res)) {
                            cachedEmptyComponent = res;
                            return res;
                        }
                    } catch (Throwable ignored) {}
                }
            }
        } catch (Throwable ignored) {}
        return null;
    }

    private static boolean isEmptyComponentResult(Object comp) {
        try {
            if (compGetStringMethod != null) {
                Object s = compGetStringMethod.invoke(comp);
                return s != null && s.toString().isEmpty();
            }
        } catch (Throwable ignored) {}
        return false;
    }

    static void flushOrNextStratum(Object ctx) {
        if (ctx == null || flushOrStratumMethod == null || flushMethodFailed) return;
        try {
            flushOrStratumMethod.invoke(ctx);
        } catch (Throwable t) {
            flushMethodFailed = true;
        }
    }

    static void setBounds(Object w, int x, int y, int ww, int wh) {
        try {
            widgetXField.setInt(w, x);
            widgetYField.setInt(w, y);
            widgetWidthField.setInt(w, ww);
            widgetHeightField.setInt(w, wh);
        } catch (Throwable ignored) {
        }
    }

    // -------------------------------------------------------------------------
    // Dynamic Reflection Discovery (1.16.5 -> 1.21.11+)
    // -------------------------------------------------------------------------

    static void resolveScreenMeta(Object screen) {
        if (screenMetaResolved) return;
        screenMetaResolved = true;

        Class<?> screenClass = screen.getClass().getSuperclass();
        if (screenClass == null) screenClass = screen.getClass();

        List<Field> intFields = new ArrayList<Field>();
        List<Field> lists = new ArrayList<Field>();

        Class<?> c = screenClass;
        while (c != null && c != Object.class) {
            for (Field f : c.getDeclaredFields()) {
                if (Modifier.isStatic(f.getModifiers())) continue;
                f.setAccessible(true);
                if (f.getType() == int.class && intFields.size() < 2) {
                    intFields.add(f);
                } else if (List.class.isAssignableFrom(f.getType())) {
                    lists.add(f);
                } else if (screenFontField == null && !f.getType().isPrimitive()) {
                    String tn = f.getType().getName();
                    if (!tn.startsWith("java.") && !tn.startsWith("org.apache.") && !tn.startsWith("org.slf4j.")) {
                        for (Method m : f.getType().getMethods()) {
                            if (m.getParameterCount() == 1 && m.getParameterTypes()[0] == String.class
                                    && m.getReturnType() == int.class) {
                                screenFontField = f;
                                fontWidthMethod = m;
                                fontWidthMethod.setAccessible(true);
                                break;
                            }
                        }
                    }
                }
            }
            if (intFields.size() >= 2 && !lists.isEmpty() && screenFontField != null) break;
            c = c.getSuperclass();
        }

        if (intFields.size() >= 2) {
            screenWidthField = intFields.get(0);
            screenHeightField = intFields.get(1);
        }
        screenListFields = lists;
    }

    static boolean looksLikeWidget(Object obj) {
        Class<?> c = obj.getClass();
        while (c != null && c != Object.class) {
            int intCount = 0;
            for (Field f : c.getDeclaredFields()) {
                if (!Modifier.isStatic(f.getModifiers()) && f.getType() == int.class) intCount++;
            }
            if (intCount >= 4) return true;
            c = c.getSuperclass();
        }
        return false;
    }

    static void resolveWidgetMeta(List<Object> candidates) {
        if (widgetMetaResolved) return;

        Class<?> base = null;
        Object sampleBtn = null;
        for (Object item : candidates) {
            Class<?> c = item.getClass();
            while (c != null && c != Object.class) {
                List<Field> ints = new ArrayList<Field>();
                for (Field f : c.getDeclaredFields()) {
                    if (!Modifier.isStatic(f.getModifiers()) && f.getType() == int.class) {
                        f.setAccessible(true);
                        ints.add(f);
                    }
                }
                if (ints.size() >= 4) {
                    try {
                        int v0 = ints.get(0).getInt(item);
                        int v1 = ints.get(1).getInt(item);
                        if (v0 == 200 && v1 == 20) {
                            base = c;
                            sampleBtn = item;
                            widgetWidthField = ints.get(0);
                            widgetHeightField = ints.get(1);
                            widgetXField = ints.get(2);
                            widgetYField = ints.get(3);
                            break;
                        }
                    } catch (Throwable ignored) {
                    }
                }
                c = c.getSuperclass();
            }
            if (base != null) break;
        }

        if (base == null || sampleBtn == null) return;
        widgetMetaResolved = true;

        List<Field> bools = new ArrayList<Field>();
        for (Field f : base.getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers())) continue;
            f.setAccessible(true);
            if (f.getType() == boolean.class) {
                bools.add(f);
            } else if (widgetMsgField == null && !f.getType().isPrimitive() && !f.getType().getName().startsWith("java.")) {
                // CRITICAL FIX: ALWAYS pick `getString()` (from Brigadier Message, never obfuscated!)
                // instead of `a()` (`getContents()`, which returns "" on TranslatableComponent!).
                Method exactGetString = null;
                Method fallbackStr = null;
                for (Method m : f.getType().getMethods()) {
                    if (m.getParameterCount() == 0 && m.getReturnType() == String.class) {
                        if ("getString".equals(m.getName())) {
                            exactGetString = m;
                            break;
                        } else if (!"toString".equals(m.getName()) && fallbackStr == null) {
                            fallbackStr = m;
                        }
                    }
                }
                if (exactGetString != null || fallbackStr != null) {
                    widgetMsgField = f;
                    compGetStringMethod = exactGetString != null ? exactGetString : fallbackStr;
                    compGetStringMethod.setAccessible(true);
                }
            }
        }
        for (Field bf : bools) {
            try {
                if (bf.getBoolean(sampleBtn)) {
                    if (widgetActiveField == null) widgetActiveField = bf;
                    else if (widgetVisibleField == null) widgetVisibleField = bf;
                }
            } catch (Throwable ignored) {
            }
        }
    }

    static void resolveRenderMeta(Object screen, Object ctx) {
        if (renderMetaResolved || ctx == null) return;
        renderMetaResolved = true;

        Class<?> ctxCls = ctx.getClass();
        Class<?> fontCls = screenFontField != null ? screenFontField.getType() : null;

        // CRITICAL FIX: On 1.20+ GuiGraphics has BOTH `fill(x1,y1,x2,y2,col)` (`a`) AND
        // `renderOutline(x,y,w,h,col)` (`b`) with identical signature `(IIIII)V`!
        // Always prefer `fill` / `method_25294`, exclude `renderOutline`/`drawBorder`/`method_49601`,
        // and sort alphabetically so `a(IIIII)V` ALWAYS beats `b(IIIII)V`!
        List<Method> fiveIntMethods = new ArrayList<Method>();
        for (Method m : ctxCls.getMethods()) {
            if (!Modifier.isStatic(m.getModifiers()) && m.getReturnType() == void.class) {
                Class<?>[] p = m.getParameterTypes();
                if (p.length == 5 && p[0] == int.class && p[1] == int.class
                        && p[2] == int.class && p[3] == int.class && p[4] == int.class) {
                    String mn = m.getName();
                    if ("renderOutline".equals(mn) || "outline".equals(mn) || "drawBorder".equals(mn) || "method_49601".equals(mn)) {
                        continue;
                    }
                    fiveIntMethods.add(m);
                }
            }
        }
        if (!fiveIntMethods.isEmpty()) {
            Collections.sort(fiveIntMethods, new Comparator<Method>() {
                @Override
                public int compare(Method m1, Method m2) {
                    return m1.getName().compareTo(m2.getName());
                }
            });
            Method chosen = fiveIntMethods.get(0);
            for (Method m : fiveIntMethods) {
                String mn = m.getName();
                if ("fill".equals(mn) || "method_25294".equals(mn)) {
                    chosen = m;
                    break;
                }
            }
            fillMethod = chosen;
            fillMethod.setAccessible(true);
            isGuiGraphicsMode = true;
        }

        if (isGuiGraphicsMode) {
            // Discover nextStratum() (MC 1.21.6 -> 26.4.1+) or flush() (MC 1.20.0 -> 1.21.5)
            // so our fills ALWAYS render strictly on top of previously batched vanilla text!
            List<Method> voidZeroMethods = new ArrayList<Method>();
            for (Method m : ctxCls.getDeclaredMethods()) {
                if (Modifier.isPublic(m.getModifiers()) && !Modifier.isStatic(m.getModifiers())
                        && m.getParameterCount() == 0 && m.getReturnType() == void.class) {
                    String mn = m.getName();
                    if ("disableScissor".equals(mn) || "method_51450".equals(mn)
                            || "blurBeforeThisStratum".equals(mn) || "method_70854".equals(mn)) {
                        continue;
                    }
                    voidZeroMethods.add(m);
                }
            }
            Collections.sort(voidZeroMethods, new Comparator<Method>() {
                @Override
                public int compare(Method m1, Method m2) {
                    return m1.getName().compareTo(m2.getName());
                }
            });
            for (Method m : voidZeroMethods) {
                String mn = m.getName();
                if ("nextStratum".equals(mn) || "method_70853".equals(mn)
                        || "flush".equals(mn) || "method_51452".equals(mn)) {
                    flushOrStratumMethod = m;
                    flushOrStratumMethod.setAccessible(true);
                    break;
                }
            }
            // Obfuscated 1.20.0 - 1.21.11: ProGuard orders flush()/nextStratum() alphabetically before disableScissor()
            if (flushOrStratumMethod == null && !voidZeroMethods.isEmpty()) {
                flushOrStratumMethod = voidZeroMethods.get(0);
                flushOrStratumMethod.setAccessible(true);
            }

            if (fontCls != null) {
                for (Method m : ctxCls.getMethods()) {
                    if (!Modifier.isStatic(m.getModifiers())) {
                        Class<?>[] p = m.getParameterTypes();
                        if (p.length == 6 && p[0] == fontCls && p[1] == String.class
                                && p[2] == int.class && p[3] == int.class
                                && p[4] == int.class && p[5] == boolean.class) {
                            drawStringMethod = m;
                            drawStringMethod.setAccessible(true);
                            drawStringTakesBool = true;
                            break;
                        }
                    }
                }
            }
            return;
        }

        Class<?> c = screen.getClass();
        while (c != null && c != Object.class) {
            for (Method m : c.getDeclaredMethods()) {
                if (Modifier.isStatic(m.getModifiers()) && m.getReturnType() == void.class) {
                    Class<?>[] p = m.getParameterTypes();
                    if (p.length == 6 && p[0].isAssignableFrom(ctxCls)
                            && p[1] == int.class && p[2] == int.class
                            && p[3] == int.class && p[4] == int.class && p[5] == int.class) {
                        fillMethod = m;
                        fillMethod.setAccessible(true);
                        break;
                    }
                }
            }
            if (fillMethod != null) break;
            c = c.getSuperclass();
        }

        if (fontCls != null) {
            for (Method m : fontCls.getMethods()) {
                if (!Modifier.isStatic(m.getModifiers()) && m.getReturnType() == int.class) {
                    Class<?>[] p = m.getParameterTypes();
                    if (p.length == 5 && p[0].isAssignableFrom(ctxCls) && p[1] == String.class
                            && p[2] == float.class && p[3] == float.class && p[4] == int.class) {
                        drawStringMethod = m;
                        drawStringMethod.setAccessible(true);
                        drawStringIsOnFont = true;
                        break;
                    }
                }
            }
            if (drawStringMethod == null) {
                c = screen.getClass();
                while (c != null && c != Object.class) {
                    for (Method m : c.getDeclaredMethods()) {
                        if (Modifier.isStatic(m.getModifiers()) && m.getReturnType() == void.class) {
                            Class<?>[] p = m.getParameterTypes();
                            if (p.length == 6 && p[0].isAssignableFrom(ctxCls) && p[1] == fontCls
                                    && p[2] == String.class && p[3] == int.class
                                    && p[4] == int.class && p[5] == int.class) {
                                drawStringMethod = m;
                                drawStringMethod.setAccessible(true);
                                drawStringIsStatic = true;
                            }
                        }
                    }
                    if (drawStringMethod != null) break;
                    c = c.getSuperclass();
                }
            }
        }
    }

    static void fill(Object ctx, int x1, int y1, int x2, int y2, int color) {
        if (fillMethod == null) return;
        try {
            if (isGuiGraphicsMode) fillMethod.invoke(ctx, x1, y1, x2, y2, color);
            else fillMethod.invoke(null, ctx, x1, y1, x2, y2, color);
        } catch (Throwable ignored) {
        }
    }

    static void drawText(Object ctx, Object font, String text, int x, int y, int color) {
        if (drawStringMethod == null || font == null || text == null) return;
        try {
            if (isGuiGraphicsMode && drawStringTakesBool) {
                drawStringMethod.invoke(ctx, font, text, x, y, color, Boolean.TRUE);
            } else if (drawStringIsOnFont) {
                drawStringMethod.invoke(font, ctx, text, (float) x, (float) y, color);
            } else if (drawStringIsStatic) {
                drawStringMethod.invoke(null, ctx, font, text, x, y, color);
            }
        } catch (Throwable ignored) {
        }
    }

    static int textWidth(Object font, String text) {
        if (text == null) return 0;
        if (font != null && fontWidthMethod != null) {
            try {
                return ((Integer) fontWidthMethod.invoke(font, text)).intValue();
            } catch (Throwable ignored) {
            }
        }
        return text.length() * 6;
    }

    static int getInt(Object obj, Field f, int fallback) {
        if (obj == null || f == null) return fallback;
        try { return f.getInt(obj); } catch (Throwable t) { return fallback; }
    }

    static boolean isWidgetActive(Object w) {
        if (widgetActiveField == null) return true;
        try { return widgetActiveField.getBoolean(w); } catch (Throwable t) { return true; }
    }

    static boolean isWidgetVisible(Object w) {
        if (widgetVisibleField == null) return true;
        try { return widgetVisibleField.getBoolean(w); } catch (Throwable t) { return true; }
    }

    static String getWidgetLabel(Object w) {
        if (widgetMsgField == null) return "";
        try {
            Object comp = widgetMsgField.get(w);
            if (comp == null) return "";
            if (compGetStringMethod != null) {
                Object s = compGetStringMethod.invoke(comp);
                if (s != null) {
                    String str = s.toString();
                    if (!str.isEmpty()) return str;
                }
            }
            return "";
        } catch (Throwable t) {
            return "";
        }
    }

    static String getWidgetRawDebug(Object w) {
        if (widgetMsgField == null) return "";
        try {
            Object comp = widgetMsgField.get(w);
            return comp != null ? comp.toString() : "";
        } catch (Throwable t) {
            return "";
        }
    }
}
