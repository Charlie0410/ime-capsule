# IME Capsule

极轻量、原生高效的 Windows 输入法状态指示器（仿 macOS 切换输入法时的悬浮胶囊提示）。使用纯 Rust 与 `windows-rs` 构建，单文件发布、零外部运行时依赖、待机 CPU 0%。

## 核心特性

- **双层状态检测（聚焦 Windows 默认输入法）**
  - 键盘配置层：`GetKeyboardLayout` + `VK_CAPITAL`
  - IME 模式层：`ImmGetDefaultIMEWnd` + `SendMessageTimeoutW`（`SMTO_ABORTIFHUNG | SMTO_BLOCK`，40 ms 超时防卡死）
  - 简繁状态：通过 `Ctrl+Shift+F` 与注册表 `HKCU\Software\Microsoft\InputMethod\Settings\CHS\Output charset` 校验，避免 IDE 全局搜索误弹
  - 4 种纯净状态：**`汉`**（简体中文）/ **`漢`**（繁体中文）/ **`EN`**（英文）/ **矢量锁头 + `A`**（大写锁定）
- **macOS 一致的交互节奏**
  - 仅在主动按键切换输入法（单按 `Shift`、`CapsLock`、`Ctrl+Space`、`Win+Space`、`Alt+Shift`、`Ctrl+Shift+F`）且状态确实变化时弹出，切换窗口仅静默同步状态
  - 全屏应用（D3D 独享全屏、演示模式、无边框满屏窗口）运行时自动暂停提示
  - 开始输入物理按键后触发 90 ms 平滑快速淡出，不遮挡视线
  - 连续切换时锁定当前位置、瞬时替换内容并重置停留倒计时，无上下跳动
- **4 层非阻塞光标定位**
  1. `GetGUIThreadInfo`（主线程）
  2. MSAA `AccessibleObjectFromWindow` + `OBJID_CARET`（独立 COM 工作线程）
  3. UI Automation `TextPattern2::GetCaretRange` 与 `TextPattern::GetSelection`（独立 COM 工作线程，100 ms 超时）
  4. `GetCursorPos`（Fallback）
  - 统一置于光标/鼠标右侧，靠近屏幕右边缘时自动向左翻转并限制在 `rcWork` 内
- **静态烘焙与视觉质感**
  - Apple G2 连续曲率圆角矩形（`28.6 x 22.0 dip`，`AR = 1.3`）
  - 顶部定向主光 + 底部 `#C8E4FF` 环境反光，连续高斯 SDF 柔光阴影（无色带）
  - 按 Per-Monitor DPI v2 一次性静态烘焙 4 张 32-bit 预乘 Alpha `ID2D1Bitmap`，动画阶段仅执行单次 `DrawBitmap`（纯原地弹性缩放 Pop-out，无位移）
- **极简托盘与多语言**
  - 右键菜单支持：**语言**（简体中文 / 繁體中文 / English，默认跟随系统并持久化至 `HKCU\Software\ImeCapsule\Language`）、**开机自启**、**关于**、**退出**
  - 原生 Direct2D 关于窗口，自动适配 Win11 圆角与深浅色标题栏，版本号自动嵌入构建时的 6 位 Git hash，支持 `Esc` 关闭
  - 内置多分辨率 `#0075EB` 胶囊图标（16 / 24 / 32 / 48 / 64 / 128 px），由 `build.rs` 程序化生成并嵌入可执行文件

## 目录结构

```text
ime-capsule/
├── build.rs           # 生成多分辨率 app.ico 并注入 IME_GIT_HASH
├── Cargo.toml         # 仅依赖 windows / windows-numerics（构建期 winresource）
├── src/
│   ├── main.rs        # DPI 初始化、单实例互斥、消息循环、事件调度
│   ├── ime.rs         # 双层 IME 状态判定、简繁读取、全屏检测
│   ├── hooks.rs       # WH_KEYBOARD_LL + SetWinEventHook 事件钩子
│   ├── caret.rs       # 4 层非阻塞光标定位与屏幕边界防裁切
│   ├── animation.rs   # 原地 Pop-out 弹性缩放、90 ms 输入快退状态机
│   ├── overlay.rs     # 连续曲率 SDF、边缘光照静态烘焙与分层窗口渲染
│   ├── theme.rs       # 系统深浅色读取与配色参数
│   ├── i18n.rs        # 简中 / 繁中 / 英语三语与注册表持久化
│   ├── tray.rs        # 托盘图标、右键菜单、开机自启
│   └── about.rs       # 原生 Direct2D 关于窗口
└── tests/
    └── no_cdot.rs     # 静态检查：禁止工程文本出现 U+00B7 (cdot)
```

## 构建与测试

环境要求：Windows 10/11、Rust（MSVC 工具链，支持 edition 2024）。

```powershell
# 运行单元测试与静态检查
cargo test

# Release 编译（开启 opt-level = "z"、LTO、strip、panic = "abort"）
cargo build --release
```

编译产物位于 `target\release\ime-capsule.exe`（约 285 KB，单文件直接运行，无需安装）。
