package vynx.agent;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;

/**
 * OneClient-inspired in-game Multiplayer Screen (JoinMultiplayerScreen) overhaul for Vynx Client.
 * Works across Minecraft 1.16.5 -> 1.21.11 -> 26.3 / 26.4.1+ (Vanilla, OptiFine, Fabric, Forge),
 * and toggles seamlessly between Vynx OneClient UI and Vanilla UI!
 */
public final class VynxMultiplayerHook {
    private static final int COL_BAR_BG         = 0xEB090E09;
    private static final int COL_SIDE_VEIL      = 0x9C060A06;
    private static final int COL_FRAME_BORDER   = 0xFF34562C;
    private static final int COL_FRAME_ACCENT   = 0xFF52A535;
    private static final int COL_DANGER_BG      = 0xFF8E2B32;
    private static final int COL_DANGER_HOV     = 0xFFB83842;
    private static final int COL_DANGER_HI      = 0xFFE06670;
    private static final int COL_DANGER_SH      = 0xFF52161A;
    private static final int COL_PILL_BG        = 0xD8132211;
    private static final int COL_COLHDR_BG      = 0xE20C140C;

    private static Object lastMpScreen = null;
    private static int mpWidth = 427;
    private static int mpHeight = 240;
    private static int activeHeaderH = 54;
    private static int activeFooterH = 48;
    private static boolean modernResizableList = false;
    private static boolean loggedMpInit = false;
    private static boolean loggedMpErr = false;

    private static Object serverListWidget = null;
    private static Method listUpdateSizeMethod = null; // updateSizeAndPosition(III)V
    private static Method listChildrenMethod = null;
    private static Method listGetRowLeftMethod = null;
    private static Method listGetRowRightMethod = null;
    private static int[] origListBounds = null; // x, y, w, h

    private static final Map<Object, int[]> origBtnBounds = new IdentityHashMap<Object, int[]>();
    private static final List<MpBtn> trackedBtns = new ArrayList<MpBtn>();
    private static final List<Object> hiddenTitleWidgets = new ArrayList<Object>();

    // Switch UI pill bounds in Multiplayer header/footer
    private static int toggleX, toggleY, toggleW, toggleH;

    private static final class MpBtn {
        final Object widget;
        final int origX, origY, origW, origH;
        final String role; // join, direct, add, edit, delete, refresh, back, other
        final Object origMessage;
        final String cachedLabel;

        MpBtn(Object w, int x, int y, int width, int height, String role, Object origMessage, String cachedLabel) {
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

    public static void onMpInit(Object screen) {
        try {
            VynxHook.ensureModeLoaded();
            VynxHook.resolveScreenMeta(screen);
            mpWidth = VynxHook.getInt(screen, VynxHook.screenWidthField, 427);
            mpHeight = VynxHook.getInt(screen, VynxHook.screenHeightField, 240);
            lastMpScreen = screen;

            discoverServerList(screen);
            collectMpButtons(screen);

            if (VynxHook.isVynxMode()) {
                applyOneClientLayout();
            } else {
                restoreVanillaMpLayout();
            }

            if (!loggedMpInit) {
                loggedMpInit = true;
                System.out.println("[VYNX-INGAME] MultiplayerInit OK: " + mpWidth + "x" + mpHeight
                        + " buttons=" + trackedBtns.size()
                        + " resizableList=" + modernResizableList
                        + " mode=" + VynxHook.uiMode);
            }
        } catch (Throwable t) {
            System.err.println("[VYNX-INGAME] onMpInit error: " + t);
            t.printStackTrace();
        }
    }

    public static void onMpRenderSingle(Object screen, Object ctx) {
        int[] m = VynxHook.extractCtxMouse(ctx);
        onMpRender(screen, ctx, m[0], m[1], 0.0f);
    }

    public static void onMpRender(Object screen, Object ctx, int mouseX, int mouseY, float delta) {
        try {
            if (screen != lastMpScreen) {
                onMpInit(screen);
            }
            VynxHook.resolveRenderMeta(screen, ctx);
            if (VynxHook.fillMethod == null) return;

            int sw = VynxHook.getInt(screen, VynxHook.screenWidthField, mpWidth);
            int sh = VynxHook.getInt(screen, VynxHook.screenHeightField, mpHeight);
            if (sw != mpWidth || sh != mpHeight) {
                mpWidth = sw;
                mpHeight = sh;
                if (VynxHook.isVynxMode()) {
                    applyOneClientLayout();
                }
            }

            Object font = VynxHook.screenFontField != null ? VynxHook.screenFontField.get(screen) : null;

            // Flush vanilla BufferSource / bump GuiRenderState stratum BEFORE our overlay
            // so our header bar & buttons ALWAYS cover vanilla "Play Multiplayer" and button text!
            VynxHook.flushOrNextStratum(ctx);

            if (!VynxHook.isVynxMode()) {
                // Vanilla mode: show compact top-right "Vynx UI" toggle pill so user can switch back anytime!
                renderVanillaSwitchPill(ctx, font, sw, mouseX, mouseY);
                return;
            }

            renderOneClientChrome(ctx, font, sw, sh, mouseX, mouseY);
        } catch (Throwable t) {
            if (!loggedMpErr) {
                loggedMpErr = true;
                System.err.println("[VYNX-INGAME] onMpRender error: " + t);
                t.printStackTrace();
            }
        }
    }

    public static boolean onMpClickClassic(Object screen, double mx, double my, int button) {
        return handleMpClick(screen, mx, my, VynxHook.isLeftClick(button));
    }

    public static boolean onMpClickModern(Object screen, Object mouseEvent, boolean doubleClick) {
        double[] c = VynxHook.extractModernClick(mouseEvent);
        return handleMpClick(screen, c[0], c[1], c[2] > 0.5);
    }

    private static boolean handleMpClick(Object screen, double mx, double my, boolean isLeft) {
        if (!isLeft) return false;
        if (toggleW > 0 && VynxHook.inRect(mx, my, toggleX, toggleY, toggleW, toggleH)) {
            if (VynxHook.isVynxMode()) {
                VynxHook.saveMode("vanilla");
                restoreVanillaMpLayout();
            } else {
                VynxHook.saveMode("vynx");
                applyOneClientLayout();
            }
            return true;
        }
        return false;
    }

    // -------------------------------------------------------------------------
    // OneClient-Inspired Multiplayer Layout & Rendering
    // -------------------------------------------------------------------------

    private static void renderVanillaSwitchPill(Object ctx, Object font, int sw, int mx, int my) {
        String txt = VynxHook.IS_VI ? "Giao diện Vynx" : (VynxHook.IS_ZH ? "Vynx 界面" : "Vynx UI");
        toggleW = VynxHook.textWidth(font, txt) + 24;
        toggleH = 18;
        toggleX = sw - toggleW - 8;
        toggleY = 7;
        boolean hov = VynxHook.inRect(mx, my, toggleX, toggleY, toggleW, toggleH);
        VynxHook.fill(ctx, toggleX, toggleY, toggleX + toggleW, toggleY + toggleH, hov ? 0xEA1D3818 : 0xC80A100A);
        VynxHook.drawRectOutline(ctx, toggleX, toggleY, toggleW, toggleH, 1, hov ? VynxHook.COL_VYNX_GREEN_HI : VynxHook.COL_ORNAMENT_INNER);
        VynxHook.drawUserVLogo(ctx, toggleX + 3, toggleY + 3, 12);
        VynxHook.drawText(ctx, font, txt, toggleX + 19, toggleY + 5, VynxHook.COL_WHITE);
    }

    private static void renderOneClientChrome(Object ctx, Object font, int sw, int sh, int mx, int my) {
        int listTop = activeHeaderH;
        int listBot = sh - activeFooterH;

        // Compute framed server card container X bounds around the real ServerSelectionList rows
        int rowLeft = (sw - 308) / 2;
        int rowRight = rowLeft + 308;
        if (serverListWidget != null && listGetRowLeftMethod != null && listGetRowRightMethod != null) {
            try {
                int rl = ((Integer) listGetRowLeftMethod.invoke(serverListWidget)).intValue();
                int rr = ((Integer) listGetRowRightMethod.invoke(serverListWidget)).intValue();
                if (rr - rl >= 160 && rr - rl <= sw) {
                    rowLeft = rl;
                    rowRight = rr;
                }
            } catch (Throwable ignored) {}
        }
        int frameL = Math.max(8, rowLeft - 10);
        int frameR = Math.min(sw - 8, rowRight + 14);
        int frameW = Math.max(120, frameR - frameL);

        // 1. Subtle dark side backdrop curtains left & right of the centered OneClient server container
        if (frameL > 0) {
            VynxHook.fill(ctx, 0, listTop, frameL, listBot, COL_SIDE_VEIL);
        }
        if (frameR < sw) {
            VynxHook.fill(ctx, frameR, listTop, sw, listBot, COL_SIDE_VEIL);
        }

        // Crisp glowing frame around the server list container (never paints over server rows!)
        VynxHook.fill(ctx, frameL - 1, listTop, frameL, listBot, COL_FRAME_BORDER);
        VynxHook.fill(ctx, frameR, listTop, frameR + 1, listBot, COL_FRAME_BORDER);
        // Emerald vertical accent ticks on container edges
        VynxHook.fill(ctx, frameL - 1, listTop, frameL, Math.min(listBot, listTop + 26), COL_FRAME_ACCENT);
        VynxHook.fill(ctx, frameR, listTop, frameR + 1, Math.min(listBot, listTop + 26), COL_FRAME_ACCENT);

        // 2. Top OneClient Header Bar (completely covers vanilla centered "Play Multiplayer" title)
        int topBarH = modernResizableList ? (activeHeaderH - 14) : activeHeaderH;
        VynxHook.fill(ctx, 0, 0, sw, topBarH, COL_BAR_BG);
        VynxHook.fill(ctx, 0, 0, sw, 2, COL_FRAME_ACCENT);
        VynxHook.fill(ctx, 0, topBarH - 1, sw, topBarH, COL_FRAME_BORDER);

        // Brand Logo + MULTIPLAYER Title + Server Count Pill
        int logoSz = topBarH >= 38 ? 18 : 14;
        int logoY = (topBarH - logoSz) / 2 + 1;
        VynxHook.drawUserVLogo(ctx, 10, logoY, logoSz);

        String titleTxt = VynxHook.IS_VI ? "CHƠI MẠNG" : (VynxHook.IS_ZH ? "多人游戏" : "MULTIPLAYER");
        int titleX = 10 + logoSz + 7;
        int titleY = (topBarH - 8) / 2 + 1;
        VynxHook.drawText(ctx, font, titleTxt, titleX, titleY, VynxHook.COL_WHITE);

        int serverCount = getServerCount();
        String countTxt = VynxHook.IS_VI
                ? (serverCount + " MÁY CHỦ")
                : (VynxHook.IS_ZH ? (serverCount + " 服务器") : (serverCount + (serverCount == 1 ? " SERVER" : " SERVERS")));
        int pillX = titleX + VynxHook.textWidth(font, titleTxt) + 8;
        int pillW = VynxHook.textWidth(font, countTxt) + 10;
        int pillY = (topBarH - 14) / 2 + 1;
        if (pillX + pillW < sw - 180) {
            VynxHook.fill(ctx, pillX, pillY, pillX + pillW, pillY + 14, COL_PILL_BG);
            VynxHook.drawRectOutline(ctx, pillX, pillY, pillW, 14, 1, COL_FRAME_ACCENT);
            VynxHook.drawText(ctx, font, countTxt, pillX + 5, pillY + 3, VynxHook.COL_VYNX_GREEN_HI);
        }

        // Subtle column header strip directly above the server list (modern MC 1.20.5+/26.x)
        if (modernResizableList) {
            VynxHook.fill(ctx, 0, topBarH, sw, listTop, 0xCC060A06);
            VynxHook.fill(ctx, frameL - 1, topBarH, frameR + 1, listTop, COL_COLHDR_BG);
            VynxHook.drawRectOutline(ctx, frameL - 1, topBarH, frameW + 2, listTop - topBarH, 1, COL_FRAME_BORDER);
            VynxHook.fill(ctx, frameL - 1, topBarH, frameR + 1, topBarH + 1, COL_FRAME_ACCENT);
            String colLeft = VynxHook.IS_VI ? "DANH SÁCH MÁY CHỦ" : (VynxHook.IS_ZH ? "服务器列表" : "SERVER LIST");
            String colRight = VynxHook.IS_VI ? "NHẤP ĐÚP ĐỂ VÀO" : (VynxHook.IS_ZH ? "双击加入" : "DOUBLE-CLICK TO JOIN");
            VynxHook.drawText(ctx, font, colLeft, frameL + 8, topBarH + 3, VynxHook.COL_VYNX_GREEN_HI);
            int crw = VynxHook.textWidth(font, colRight);
            if (frameW > 220) {
                VynxHook.drawText(ctx, font, colRight, frameR - crw - 8, topBarH + 3, VynxHook.COL_MUTED);
            }
        }

        // Empty-state hint when no servers exist yet
        if (serverCount == 0 && (listBot - listTop) > 60) {
            int cy = (listTop + listBot) / 2 - 14;
            int ew = Math.min(frameW - 24, 240);
            int ex = (sw - ew) / 2;
            VynxHook.fill(ctx, ex, cy, ex + ew, cy + 32, 0xCC0B120B);
            VynxHook.drawRectOutline(ctx, ex, cy, ew, 32, 1, COL_FRAME_BORDER);
            String e1 = VynxHook.IS_VI ? "Chưa có máy chủ nào" : (VynxHook.IS_ZH ? "暂无服务器" : "No servers added yet");
            String e2 = VynxHook.IS_VI ? "Bấm + Thêm máy chủ hoặc Kết nối nhanh" : (VynxHook.IS_ZH ? "点击添加服务器或直接连接" : "Click Add Server or Direct Connect");
            VynxHook.drawText(ctx, font, e1, ex + (ew - VynxHook.textWidth(font, e1)) / 2, cy + 6, VynxHook.COL_WHITE);
            VynxHook.drawText(ctx, font, e2, ex + (ew - VynxHook.textWidth(font, e2)) / 2, cy + 18, VynxHook.COL_MUTED);
        }

        // 3. Bottom OneClient Action Dock
        VynxHook.fill(ctx, 0, listBot, sw, sh, COL_BAR_BG);
        VynxHook.fill(ctx, 0, listBot, sw, listBot + 1, COL_FRAME_BORDER);
        VynxHook.fill(ctx, frameL - 1, listBot, frameR + 1, listBot + 2, COL_FRAME_ACCENT);

        // 4. Render every relocated button with 100% opaque sleek Vynx × OneClient beveled styling!
        for (MpBtn b : trackedBtns) {
            if (!VynxHook.isWidgetVisible(b.widget)) continue;
            int wx = VynxHook.getInt(b.widget, VynxHook.widgetXField, b.origX);
            int wy = VynxHook.getInt(b.widget, VynxHook.widgetYField, b.origY);
            int ww = VynxHook.getInt(b.widget, VynxHook.widgetWidthField, b.origW);
            int wh = VynxHook.getInt(b.widget, VynxHook.widgetHeightField, b.origH);

            boolean active = VynxHook.isWidgetActive(b.widget);
            boolean hov = active && VynxHook.inRect(mx, my, wx, wy, ww, wh);
            boolean isPrimary = "join".equals(b.role) || "add".equals(b.role);
            boolean isDanger = "delete".equals(b.role);

            int body, hi, shd;
            if (!active) {
                body = VynxHook.COL_BTN_DIS;
                hi = 0xFF363C36;
                shd = 0xFF171A17;
            } else if (isDanger) {
                body = hov ? COL_DANGER_HOV : (0xFF3D2628);
                hi = hov ? COL_DANGER_HI : 0xFF663B3F;
                shd = hov ? COL_DANGER_SH : 0xFF221214;
            } else if (isPrimary) {
                body = hov ? VynxHook.COL_VYNX_GREEN_HOV : VynxHook.COL_VYNX_GREEN;
                hi = VynxHook.COL_VYNX_GREEN_HI;
                shd = VynxHook.COL_VYNX_GREEN_SH;
            } else if (hov) {
                body = VynxHook.COL_VYNX_GREEN;
                hi = VynxHook.COL_VYNX_GREEN_HI;
                shd = VynxHook.COL_VYNX_GREEN_SH;
            } else {
                body = 0xFF2B342B;
                hi = 0xFF455445;
                shd = 0xFF161C16;
            }

            VynxHook.fill(ctx, wx, wy, wx + ww, wy + wh, VynxHook.COL_BTN_OUTLINE);
            VynxHook.fill(ctx, wx + 1, wy + 1, wx + ww - 1, wy + wh - 1, body);
            VynxHook.fill(ctx, wx + 1, wy + 1, wx + ww - 1, wy + 2, hi);
            VynxHook.fill(ctx, wx + 1, wy + 1, wx + 2, wy + wh - 2, hi);
            VynxHook.fill(ctx, wx + 1, wy + wh - 2, wx + ww - 1, wy + wh - 1, shd);
            VynxHook.fill(ctx, wx + ww - 2, wy + 2, wx + ww - 1, wy + wh - 1, shd);

            String label = getCompactMpLabel(b);
            if (label != null && !label.isEmpty()) {
                int maxTw = ww - 8;
                while (label.length() > 3 && VynxHook.textWidth(font, label) > maxTw) {
                    label = label.substring(0, label.length() - 2) + ".";
                }
                int tw = VynxHook.textWidth(font, label);
                int tx = wx + (ww - tw) / 2;
                int ty = wy + (wh - 8) / 2;
                int tc = !active ? VynxHook.COL_MUTED : VynxHook.COL_WHITE;
                VynxHook.drawText(ctx, font, label, tx, ty, tc);
            }
        }

        // 5. Right side of Footer: Switch UI toggle pill (live toggle to Vanilla & back!)
        String swTxt = VynxHook.IS_VI ? "Đổi UI" : (VynxHook.IS_ZH ? "切换UI" : "Vanilla UI");
        toggleW = VynxHook.textWidth(font, swTxt) + 14;
        toggleH = 18;
        toggleX = sw - toggleW - 10;
        toggleY = listBot + (activeFooterH - toggleH) / 2;
        if (toggleX > 280) {
            boolean thov = VynxHook.inRect(mx, my, toggleX, toggleY, toggleW, toggleH);
            VynxHook.fill(ctx, toggleX, toggleY, toggleX + toggleW, toggleY + toggleH, thov ? 0xE81C3418 : 0xCC111811);
            VynxHook.drawRectOutline(ctx, toggleX, toggleY, toggleW, toggleH, 1, thov ? VynxHook.COL_VYNX_GREEN_HI : COL_FRAME_BORDER);
            VynxHook.drawText(ctx, font, swTxt, toggleX + 7, toggleY + 5, thov ? VynxHook.COL_WHITE : VynxHook.COL_SUB);
        } else {
            toggleW = 0;
        }
    }

    private static String getCompactMpLabel(MpBtn b) {
        if ("add".equals(b.role)) {
            if (VynxHook.IS_VI) return "+ Thêm";
            if (VynxHook.IS_ZH) return "+ 添加";
            return "+ Add";
        }
        if ("direct".equals(b.role)) {
            if (VynxHook.IS_VI) return "Kết nối nhanh";
            if (VynxHook.IS_ZH) return "直接连接";
            return "Direct";
        }
        if ("join".equals(b.role)) {
            if (VynxHook.IS_VI) return "Vào máy chủ";
            if (VynxHook.IS_ZH) return "加入服务器";
            return "Join Server";
        }
        return (b.cachedLabel != null && !b.cachedLabel.isEmpty()) ? b.cachedLabel : VynxHook.getWidgetLabel(b.widget);
    }

    private static void applyOneClientLayout() {
        if (trackedBtns.isEmpty()) return;

        // Silence vanilla button text & hide vanilla "Play Multiplayer" StringWidget so ZERO duplicate text ever renders!
        for (MpBtn b : trackedBtns) {
            VynxHook.silenceWidgetLabel(b.widget);
        }
        if (VynxHook.widgetVisibleField != null) {
            for (Object tw : hiddenTitleWidgets) {
                try { VynxHook.widgetVisibleField.setBoolean(tw, false); } catch (Throwable ignored) {}
            }
        }

        MpBtn joinB = findRole("join");
        MpBtn directB = findRole("direct");
        MpBtn addB = findRole("add");
        MpBtn editB = findRole("edit");
        MpBtn delB = findRole("delete");
        MpBtn refB = findRole("refresh");
        MpBtn backB = findRole("back");

        if (modernResizableList && serverListWidget != null && listUpdateSizeMethod != null) {
            // Modern MC (1.20.5 -> 26.4.1+): Full OneClient header + footer layout!
            activeHeaderH = 52; // 38px main header + 14px column header strip
            activeFooterH = 44;
            int listH = Math.max(80, mpHeight - activeHeaderH - activeFooterH);
            try {
                listUpdateSizeMethod.invoke(serverListWidget, mpWidth, listH, activeHeaderH);
            } catch (Throwable ignored) {}

            int topBarH = activeHeaderH - 14;
            int btnH = 20;
            int topY = (topBarH - btnH) / 2 + 1;
            int gap = 5;
            boolean narrow = mpWidth < 460;

            // Top-right toolbar: [+ Add] [Direct] [Refresh] [Back]
            int wBack = narrow ? 42 : 50;
            int wRef = narrow ? 50 : 58;
            int wDir = narrow ? 52 : 66;
            int wAdd = narrow ? 52 : 64;

            int rx = mpWidth - 10;
            if (backB != null) {
                rx -= wBack;
                VynxHook.setBounds(backB.widget, rx, topY, wBack, btnH);
                rx -= gap;
            }
            if (refB != null) {
                rx -= wRef;
                VynxHook.setBounds(refB.widget, rx, topY, wRef, btnH);
                rx -= gap;
            }
            if (directB != null) {
                rx -= wDir;
                VynxHook.setBounds(directB.widget, rx, topY, wDir, btnH);
                rx -= gap;
            }
            if (addB != null) {
                rx -= wAdd;
                VynxHook.setBounds(addB.widget, rx, topY, wAdd, btnH);
            }

            // Bottom dock: [  Join Server  ] [Edit] [Delete] centered/aligned cleanly!
            int botY = mpHeight - activeFooterH + (activeFooterH - 22) / 2;
            int wJoin = narrow ? 96 : 124;
            int wEdit = narrow ? 52 : 64;
            int wDel = narrow ? 54 : 66;
            int totalBotW = (joinB != null ? wJoin : 0)
                    + (editB != null ? (wEdit + gap) : 0)
                    + (delB != null ? (wDel + gap) : 0);
            int lx = Math.max(12, (mpWidth - totalBotW) / 2 - (mpWidth > 480 ? 20 : 0));

            if (joinB != null) {
                VynxHook.setBounds(joinB.widget, lx, botY, wJoin, 22);
                lx += wJoin + gap;
            }
            if (editB != null) {
                VynxHook.setBounds(editB.widget, lx, botY, wEdit, 22);
                lx += wEdit + gap;
            }
            if (delB != null) {
                VynxHook.setBounds(delB.widget, lx, botY, wDel, 22);
            }
        } else {
            // Classic MC (1.16.5 - 1.20.4): Fit pixel-exact to vanilla list viewport (32 .. sh - 64)
            activeHeaderH = 32;
            activeFooterH = 64;
            int topY = 6;
            int gap = 5;
            int rx = mpWidth - 8;
            if (backB != null) {
                rx -= 50;
                VynxHook.setBounds(backB.widget, rx, topY, 50, 20);
                rx -= gap;
            }
            if (refB != null) {
                rx -= 56;
                VynxHook.setBounds(refB.widget, rx, topY, 56, 20);
            }

            // Sleek 2-row centered dock in bottom 64px
            int row1Y = mpHeight - 54;
            int row2Y = mpHeight - 29;
            int wJoin = 104, wDir = 86, wAdd = 86;
            int r1W = wJoin + gap + wDir + gap + wAdd;
            int x1 = Math.max(10, (mpWidth - r1W) / 2);
            if (joinB != null) { VynxHook.setBounds(joinB.widget, x1, row1Y, wJoin, 20); x1 += wJoin + gap; }
            if (directB != null) { VynxHook.setBounds(directB.widget, x1, row1Y, wDir, 20); x1 += wDir + gap; }
            if (addB != null) { VynxHook.setBounds(addB.widget, x1, row1Y, wAdd, 20); }

            int wEdit = 76, wDel = 76;
            int r2W = wEdit + gap + wDel;
            int x2 = Math.max(10, (mpWidth - r2W) / 2);
            if (editB != null) { VynxHook.setBounds(editB.widget, x2, row2Y, wEdit, 20); x2 += wEdit + gap; }
            if (delB != null) { VynxHook.setBounds(delB.widget, x2, row2Y, wDel, 20); }
        }
    }

    private static void restoreVanillaMpLayout() {
        for (MpBtn b : trackedBtns) {
            int[] orig = origBtnBounds.get(b.widget);
            if (orig != null) {
                VynxHook.setBounds(b.widget, orig[0], orig[1], orig[2], orig[3]);
            }
            VynxHook.restoreWidgetLabel(b.widget, b.origMessage);
        }
        if (VynxHook.widgetVisibleField != null) {
            for (Object tw : hiddenTitleWidgets) {
                try { VynxHook.widgetVisibleField.setBoolean(tw, true); } catch (Throwable ignored) {}
            }
        }
        if (modernResizableList && serverListWidget != null && listUpdateSizeMethod != null && origListBounds != null) {
            try {
                listUpdateSizeMethod.invoke(serverListWidget, origListBounds[2], origListBounds[3], origListBounds[1]);
            } catch (Throwable ignored) {}
        }
    }

    // -------------------------------------------------------------------------
    // Dynamic Discovery (Buttons + ServerSelectionList)
    // -------------------------------------------------------------------------

    private static MpBtn findRole(String role) {
        for (MpBtn b : trackedBtns) {
            if (role.equals(b.role)) return b;
        }
        return null;
    }

    private static void discoverServerList(Object screen) {
        serverListWidget = null;
        listUpdateSizeMethod = null;
        listChildrenMethod = null;
        listGetRowLeftMethod = null;
        listGetRowRightMethod = null;
        modernResizableList = false;
        origListBounds = null;

        Class<?> c = screen.getClass();
        while (c != null && c != Object.class) {
            for (Field f : c.getDeclaredFields()) {
                if (Modifier.isStatic(f.getModifiers())) continue;
                try {
                    f.setAccessible(true);
                    Object val = f.get(screen);
                    if (val == null) continue;
                    String cn = val.getClass().getName();
                    boolean looksLikeList = cn.contains("ServerSelectionList")
                            || f.getName().contains("serverSelectionList")
                            || hasMethod(val.getClass(), "updateSizeAndPosition", int.class, int.class, int.class)
                            || hasMethod(val.getClass(), "getRowLeft");
                    if (!looksLikeList) {
                        // Obfuscated check (1.16.5): extends AbstractSelectionList -> has children() returning List & getRowWidth/int fields
                        for (Method m : val.getClass().getMethods()) {
                            if (m.getParameterCount() == 3 && m.getReturnType() == void.class
                                    && m.getParameterTypes()[0] == int.class
                                    && m.getParameterTypes()[1] == int.class
                                    && m.getParameterTypes()[2] == int.class
                                    && VynxHook.looksLikeWidget(val)) {
                                looksLikeList = true;
                                break;
                            }
                        }
                    }
                    if (!looksLikeList) continue;

                    serverListWidget = val;
                    Class<?> lc = val.getClass();
                    try {
                        listUpdateSizeMethod = lc.getMethod("updateSizeAndPosition", int.class, int.class, int.class);
                        listUpdateSizeMethod.setAccessible(true);
                        modernResizableList = true;
                    } catch (Throwable ignored) {}
                    try {
                        listChildrenMethod = lc.getMethod("children");
                        listChildrenMethod.setAccessible(true);
                    } catch (Throwable ignored) {}
                    try {
                        listGetRowLeftMethod = lc.getMethod("getRowLeft");
                        listGetRowLeftMethod.setAccessible(true);
                        listGetRowRightMethod = lc.getMethod("getRowRight");
                        listGetRowRightMethod.setAccessible(true);
                    } catch (Throwable ignored) {}

                    if (modernResizableList && VynxHook.widgetXField != null) {
                        origListBounds = new int[]{
                                VynxHook.getInt(val, VynxHook.widgetXField, 0),
                                VynxHook.getInt(val, VynxHook.widgetYField, 33),
                                VynxHook.getInt(val, VynxHook.widgetWidthField, mpWidth),
                                VynxHook.getInt(val, VynxHook.widgetHeightField, mpHeight - 97)
                        };
                    }
                    return;
                } catch (Throwable ignored) {}
            }
            c = c.getSuperclass();
        }
    }

    private static boolean hasMethod(Class<?> cls, String name, Class<?>... params) {
        try {
            cls.getMethod(name, params);
            return true;
        } catch (Throwable t) {
            return false;
        }
    }

    private static int getServerCount() {
        if (serverListWidget == null) return 0;
        if (listChildrenMethod != null) {
            try {
                Object res = listChildrenMethod.invoke(serverListWidget);
                if (res instanceof List) {
                    int n = ((List<?>) res).size();
                    // Subtract LAN scanning header entry if present
                    return Math.max(0, n > 0 ? n - 1 : 0);
                }
            } catch (Throwable ignored) {}
        }
        // Fallback: scan first List field on serverListWidget (onlineServers)
        Class<?> c = serverListWidget.getClass();
        while (c != null && c != Object.class) {
            for (Field f : c.getDeclaredFields()) {
                if (!Modifier.isStatic(f.getModifiers()) && List.class.isAssignableFrom(f.getType())) {
                    try {
                        f.setAccessible(true);
                        Object v = f.get(serverListWidget);
                        if (v instanceof List) {
                            return ((List<?>) v).size();
                        }
                    } catch (Throwable ignored) {}
                }
            }
            c = c.getSuperclass();
        }
        return 0;
    }

    private static void collectMpButtons(Object screen) {
        trackedBtns.clear();
        origBtnBounds.clear();
        hiddenTitleWidgets.clear();
        if (VynxHook.screenListFields == null) return;

        IdentityHashMap<Object, Boolean> seen = new IdentityHashMap<Object, Boolean>();
        List<Object> candidates = new ArrayList<Object>();

        for (Field lf : VynxHook.screenListFields) {
            try {
                Object val = lf.get(screen);
                if (!(val instanceof List)) continue;
                for (Object item : (List<?>) val) {
                    if (item == null || item == serverListWidget || seen.containsKey(item)) continue;
                    if (VynxHook.looksLikeWidget(item)) {
                        seen.put(item, Boolean.TRUE);
                        candidates.add(item);
                    }
                }
            } catch (Throwable ignored) {}
        }

        if (candidates.isEmpty()) return;
        VynxHook.resolveWidgetMeta(candidates);
        if (VynxHook.widgetXField == null || VynxHook.widgetYField == null
                || VynxHook.widgetWidthField == null || VynxHook.widgetHeightField == null) {
            return;
        }

        // Capture original server list bounds now if not captured before widget meta was resolved
        if (modernResizableList && serverListWidget != null && origListBounds == null) {
            origListBounds = new int[]{
                    VynxHook.getInt(serverListWidget, VynxHook.widgetXField, 0),
                    VynxHook.getInt(serverListWidget, VynxHook.widgetYField, 33),
                    VynxHook.getInt(serverListWidget, VynxHook.widgetWidthField, mpWidth),
                    VynxHook.getInt(serverListWidget, VynxHook.widgetHeightField, mpHeight - 97)
            };
        }

        for (Object w : candidates) {
            int x = VynxHook.getInt(w, VynxHook.widgetXField, 0);
            int y = VynxHook.getInt(w, VynxHook.widgetYField, 0);
            int ww = VynxHook.getInt(w, VynxHook.widgetWidthField, 0);
            int wh = VynxHook.getInt(w, VynxHook.widgetHeightField, 0);

            String raw = VynxHook.getWidgetRawDebug(w).toLowerCase();
            String lbl = VynxHook.getWidgetLabel(w);
            String lowLbl = lbl.toLowerCase();
            // Hide vanilla "Play Multiplayer" StringWidget header (MC 1.20.5+ / 26.x)
            if (y < 40 && (raw.contains("multiplayer.title") || lowLbl.contains("play multiplayer") || lowLbl.contains("chơi mạng"))) {
                hiddenTitleWidgets.add(w);
                continue;
            }
            if (wh < 14 || wh > 30 || ww < 30 || ww > 220) continue;

            String role = classifyMpButton(w);
            if ("other".equals(role)) continue;
            Object origMsg = VynxHook.getWidgetMessageObj(w);
            origBtnBounds.put(w, new int[]{x, y, ww, wh});
            trackedBtns.add(new MpBtn(w, x, y, ww, wh, role, origMsg, lbl));
        }
    }

    private static String classifyMpButton(Object w) {
        String raw = VynxHook.getWidgetRawDebug(w).toLowerCase();
        String txt = VynxHook.getWidgetLabel(w).toLowerCase();
        if (raw.contains("selectserver.select") || txt.contains("join server") || txt.contains("tham gia") || txt.contains("加入服务器")) return "join";
        if (raw.contains("selectserver.direct") || txt.contains("direct") || txt.contains("trực tiếp") || txt.contains("直接连接")) return "direct";
        if (raw.contains("selectserver.add") || txt.contains("add server") || txt.contains("thêm máy chủ") || txt.contains("添加服务器")) return "add";
        if (raw.contains("selectserver.edit") || txt.equals("edit") || txt.contains("chỉnh sửa") || txt.equals("sửa") || txt.equals("编辑")) return "edit";
        if (raw.contains("selectserver.delete") || txt.equals("delete") || txt.contains("xóa") || txt.equals("删除")) return "delete";
        if (raw.contains("selectserver.refresh") || txt.contains("refresh") || txt.contains("làm mới") || txt.contains("刷新")) return "refresh";
        if (raw.contains("gui.back") || raw.contains("gui.cancel") || txt.equals("back") || txt.equals("cancel") || txt.contains("quay lại") || txt.equals("hủy") || txt.equals("取消") || txt.equals("返回")) return "back";
        return "other";
    }
}
