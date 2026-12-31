<div align="center">
  <img src="assets/vynx_icon_256.png" alt="Vynx Client Logo" width="88" />
  <h1>Vynx Client</h1>
  <p><strong>Standalone Rust Minecraft Java Edition Launcher &amp; In-Game UI Client by Ivyn</strong></p>

  <p>
    <a href="#english">🇺🇸 English</a> |
    <a href="#tieng-viet">🇻🇳 Tiếng Việt</a> |
    <a href="#chinese">🇨🇳 中文</a>
  </p>

  <p>
    <a href="https://vynx-client.huanhuynh2k8.workers.dev/">
      <img src="https://img.shields.io/badge/Website-Vynx-52A535?style=for-the-badge" alt="Vynx Website" />
    </a>
    <a href="https://ko-fi.com/devivyn">
      <img src="https://img.shields.io/badge/Ko--fi-Support%20Ivyn-FF5E5B?style=for-the-badge&logo=ko-fi&logoColor=white" alt="Support on Ko-fi" />
    </a>
    <a href="https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8">
      <img src="https://img.shields.io/badge/MoMo-Donate%20(VN)-D82D8B?style=for-the-badge" alt="Donate via MoMo" />
    </a>
  </p>

  <p>
    <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Java%20Agent-52A535?style=flat-square" alt="Rust + Java" />
    <img src="https://img.shields.io/badge/Minecraft-1.8.9%20to%2026.4.1%2B-387922?style=flat-square" alt="Minecraft Versions" />
    <img src="https://img.shields.io/badge/OS-Windows%2010%2F11-1f2d1d?style=flat-square" alt="Windows" />
  </p>
</div>

---

<a id="english"></a>
## 🇺🇸 English

**Vynx Client** is a lightweight, standalone Minecraft Java Edition launcher built in pure Rust (`egui`). Everything is packed into a single portable `.exe` (~8.7 MB) with no Electron, no Node.js, and no installer needed.

### Features
- **Single Portable `.EXE`**: Fast startup, low RAM usage, automatically hides when Minecraft launches and restores itself on exit or crash.
- **Versions & Mod Loaders**: Supports Vanilla, Fabric, Forge, OptiFine, ForgeOptiFine, and Snapshots from `1.8.9` up to `26.4.1+`, with automatic Java 8 / 17 / 21 / 25 downloads and auto-repair.
- **Modrinth & CurseForge Browser**: Search and install Mods, Shaders, Resource Packs, Data Packs, and Modpacks in 1 click, with Grid/List view, categories, and screenshot galleries.
- **Custom In-Game UI**: Built-in Java agent (`vynx-ingame.jar`, ASM 9.10.1) adds a bottom-left Vynx Title Screen and a redesigned Multiplayer screen. You can toggle back to Vanilla UI anytime inside the game.
- **Accounts & Offline Skins**: Supports Microsoft OAuth login and unlimited Offline Alts (Multiplayer unlocked), plus a local pixel skin editor and URL/username skin importer.
- **Crash Handler, Themes & Languages**: Reads crash reports and logs to point out common issues (OOM, Java, OpenGL, Mod conflicts). Includes 3 themes (Forest Green, Obsidian Green, Light Green) and 3 languages (EN / VI / ZH).

### Download & Run
1. Visit the website: [Vynx](https://vynx-client.huanhuynh2k8.workers.dev/) or download **`VynxClient.exe`** from [**Releases**](../../releases/latest).
2. Double-click to run. All game files and settings are saved inside `%APPDATA%\.vynxlauncher`.

> **Windows SmartScreen:** Because Vynx Client is an indie open-source app without a paid EV certificate, Windows may show *"Windows protected your PC"* on the first run. Click **More info > Run anyway** to launch it.

### Build from Source (Windows)
```powershell
cargo build --release --target x86_64-pc-windows-gnullvm
Copy-Item .\target\x86_64-pc-windows-gnullvm\release\mc-launcher.exe .\VynxClient.exe -Force
```

### Donate & Support Ivyn
- Ko-fi: [https://ko-fi.com/devivyn](https://ko-fi.com/devivyn)
- MoMo (Vietnam): [https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8](https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8)

---

<a id="tieng-viet"></a>
## 🇻🇳 Tiếng Việt

**Vynx Client** là launcher Minecraft Java Edition viết bằng Rust (`egui`), gọn nhẹ trong duy nhất 1 file `.exe` portable (~8.7 MB). Không dùng Electron, không cần cài đặt rườm rà, tải về là mở chơi ngay.

### Tính năng chính
- **1 File `.EXE` Portable**: Mở cực nhanh, tốn ít RAM, tự động ẩn khi Minecraft đang chạy và tự hiện lại ngay lúc thoát game hoặc gặp crash.
- **Đầy đủ phiên bản & Mod Loader**: Hỗ trợ Vanilla, Fabric, Forge, OptiFine, ForgeOptiFine và Snapshot từ `1.8.9` đến `26.4.1+`, tự tải và tự sửa lỗi Java 8 / 17 / 21 / 25.
- **Kho Modrinth & CurseForge tích hợp sẵn**: Tìm và cài 1 chạm Mods, Shaders, Resource Packs, Data Packs, Modpacks với chế độ Grid/List, bộ lọc thể loại và xem nhiều ảnh minh họa.
- **Giao diện trong game Vynx Client**: Tích hợp sẵn Java agent (`vynx-ingame.jar`, ASM 9.10.1) với Main Menu góc dưới trái và bảng Multiplayer thiết kế lại, có nút chuyển trực tiếp về giao diện Minecraft gốc bất kỳ lúc nào.
- **Tài khoản Microsoft, Alt Offline & Skin**: Hỗ trợ đăng nhập Microsoft OAuth, tạo không giới hạn Alt offline (chơi được Multiplayer) cùng trình chỉnh sửa và tải skin offline.
- **Crash Handler, Theme & Đa ngôn ngữ**: Tự kiểm tra crash report để phát hiện lỗi thiếu RAM, sai Java, OpenGL hay xung đột mod. Có 3 theme (Xanh Rừng, Đen Xanh, Sáng) và 3 ngôn ngữ (Anh / Việt / Trung).

### Cách tải và dùng
1. Truy cập trang web [Vynx](https://vynx-client.huanhuynh2k8.workers.dev/) hoặc tải **`VynxClient.exe`** trong mục [**Releases**](../../releases/latest).
2. Mở thẳng file `VynxClient.exe` lên là dùng được. Toàn bộ dữ liệu game nằm gọn ở `%APPDATA%\.vynxlauncher`.

> **Lưu ý Windows SmartScreen:** Do đây là app indie mã nguồn mở chưa mua chứng chỉ EV trả phí, Windows có thể hiện cảnh báo xanh ở lần mở đầu tiên. Bấm **More info (Thông tin thêm) > Run anyway (Vẫn chạy)** là vào bình thường.

### Tự build từ mã nguồn (Windows)
```powershell
cargo build --release --target x86_64-pc-windows-gnullvm
Copy-Item .\target\x86_64-pc-windows-gnullvm\release\mc-launcher.exe .\VynxClient.exe -Force
```

### Ủng hộ Ivyn
- Ko-fi: [https://ko-fi.com/devivyn](https://ko-fi.com/devivyn)
- MoMo: [https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8](https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8)

---

<a id="chinese"></a>
## 🇨🇳 中文

**Vynx Client** 是一款使用纯 Rust (`egui`) 开发的轻量级 Minecraft Java 版启动器。整个程序打包为单个便携 `.exe` 文件（约 8.7 MB），不依赖 Electron 或 Node.js，无需安装向导，双击即玩。

### 核心功能
- **单文件便携 `.EXE`**: 启动极快、内存占用低，进入游戏时自动隐藏，退出或崩溃后立即恢复窗口。
- **全版本与加载器支持**: 支持 `1.8.9` 至 `26.4.1+` 的原版、Fabric、Forge、OptiFine、ForgeOptiFine 与快照，自动下载并修复 Java 8 / 17 / 21 / 25 运行环境。
- **内置 Modrinth 与 CurseForge 资源中心**: 一键浏览安装模组、光影、材质包、数据包和整合包，支持网格/列表视图、分类筛选与多图预览。
- **专属游戏内界面**: 内置 ASM 9.10.1 Java Agent (`vynx-ingame.jar`)，提供左下角精致主菜单与全新设计的多人服务器列表，随时可一键切回原版界面。
- **微软正版与离线皮肤**: 支持官方微软 OAuth 登录与无限离线账号（解锁多人模式），内置本地皮肤像素编辑器与在线皮肤导入。
- **崩溃分析、多主题与多语言**: 自动读取崩溃日志并提示常见原因（内存不足、Java、OpenGL、模组冲突），提供 3 套配色主题与英/越/中三语切换。

### 下载与运行
1. 访问官网 [Vynx](https://vynx-client.huanhuynh2k8.workers.dev/) 或前往 [**Releases**](../../releases/latest) 页面下载 **`VynxClient.exe`**。
2. 双击直接运行即可，所有游戏文件统一保存在 `%APPDATA%\.vynxlauncher`。

> **Windows SmartScreen 提示:** 由于本启动器为个人开源项目，未购买付费 EV 代码签名证书，首次打开可能出现系统保护提示。点击 **更多信息 > 仍要运行** 即可正常启动。

### 从源码编译 (Windows)
```powershell
cargo build --release --target x86_64-pc-windows-gnullvm
Copy-Item .\target\x86_64-pc-windows-gnullvm\release\mc-launcher.exe .\VynxClient.exe -Force
```

### 赞助与支持 Ivyn
- Ko-fi: [https://ko-fi.com/devivyn](https://ko-fi.com/devivyn)
- MoMo: [https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8](https://me.momo.vn/X5IzT1tms2i5FjigIdIMt8)

---

*Not an official Minecraft product. Not approved by or associated with Mojang AB or Microsoft.*
