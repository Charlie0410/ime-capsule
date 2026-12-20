# IME Capsule

轻量原生 Windows 输入法状态悬浮提示器，单文件直接运行，无需安装，零外部依赖。

## 特点

- **一眼看清状态**：用简洁胶囊显示 **`汉`**（简体中文）、**`漢`**（繁体中文）、**`EN`**（英文）与 **锁头 + `A`**（大写锁定）。
- **紧随输入位置**：自动出现在输入光标右侧；无法定位光标时自动显示在鼠标指针右侧，靠近屏幕边缘自动防遮挡。
- **零打扰交互**：仅在按键切换输入法时出现（支持 `Shift`、`CapsLock`、`Ctrl+Space`、`Win+Space`、`Alt+Shift`、`Ctrl+Shift+F`）；开始打字立即轻快淡出，全屏应用运行时自动暂停。
- **极简托盘菜单**：右键可切换语言（简体中文 / 繁體中文 / English）、开启或关闭开机自启、查看关于或退出。

## 使用

从 [Releases](https://github.com/Charlie0410/ime-capsule/releases) 下载 `ime-capsule.exe` 直接运行，程序会驻留在系统托盘。

## 从源码构建

```powershell
cargo test
cargo build --release
```
