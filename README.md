# KeyBridge · CH340 麦克风按键 → Windows 快捷键

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078d4.svg)](#运行环境)
[![Rust](https://img.shields.io/badge/rust-1.82%2B-dea584.svg)](https://www.rust-lang.org/)

把 CH340 串口模块的 **CTS#（或 DSR/DCD/RI）输入线** 上的一颗锅仔片按键，变成 Windows
上的**单键 / 2 键 / 3 键组合快捷键**。带软件防抖、信号取反、点动 / 点开点关两种模式，
常驻系统托盘（键帽图标），关闭窗口即隐藏。当前版本 **0.2.1（单通道）**。

> 起因：粉色 3.5 mm 头戴麦上的锅仔片是把 **Ring 短接到 Sleeve(GND)**，主板声卡检测不到这种
> "对地短路"型按键。方案是把 Ring 接到 CH340 的 **CTS#**，用串口读电平 —— 稳定、可复现，
> 顺带还能保留麦克风原功能。完整接线说明见 **[docs/硬件接线.md](docs/硬件接线.md)**。

![主界面（浏览器 mock，浅色）](docs/screenshots/mock-v0.2.1-light.png)

---

## 功能

- **串口读线**：枚举 COM 口（自动识别 CH340，VID `1A86`），实时读取 CTS/DSR/DCD/RI。
- **信号取反开关**：硬件反相（未按下为低电平）时一键取反。
- **软件防抖**：1–300 ms 可调（默认 15 ms），按下/松开都防抖，锅仔片抖动不会连触发。
- **单通道输入**：默认读取 **CTS#**；首次引导可选 CTS# / DSR#（RTS# 是输出线读不到，
  界面里显示为 `RTS → DSR`）。高级里还能改成 DCD# / RI#。
- **开机自启动**：可选（默认关）；勾选后写当前用户注册表 Run 键，登录 Windows 静默启动到托盘，
  不需要管理员权限，取消勾选立即移除。
- **权限提示**：状态栏显示当前是"管理员 / 普通权限"；普通权限下提供"以管理员身份重启"。
  目标程序以管理员运行时，Windows 的 UIPI 会丢弃普通权限进程注入的按键，此时必须双方同权限。
- **快捷键**：单键 / 2 键 / 3 键组合，键值任意；保存前做冲突检测
  （系统保留键、其他程序已注册的全局热键、应用内重复）。
- **两种触发模式**：点动（按住时保持按键，适合 PTT）、点开点关（按一次锁定、再按一次释放）。
- **托盘**：键帽图标；触发时图标闪为"按下"样式 + 提示文字 + 可选 Windows 通知。
- **单实例**：重复启动会把已有窗口拉到前台，不会开出第二个进程（避免两个引擎抢同一个串口）。
- **改动即时生效**：任何设置改动约 0.7 秒后自动保存并下发给引擎（右上角显示"已自动应用"），
  日志里会出现"已应用配置：Ctrl+Shift+M（点动）"这类确认行，不用再手动点保存。
- **调试**：无需硬件也能用"模拟按下/松开"验证快捷键输出。

---

## 硬件接线（简版）

> **完整版（含原理图、上拉与共地、极性判断、故障排查表）见 [docs/硬件接线.md](docs/硬件接线.md)。**

| 麦克风线 | 接到 CH340 |
|---|---|
| 蓝线 Ring（按键短接到 GND 的那根） | **CTS#** |
| 黄线 GND | **GND**（必须共地） |
| 白线 Tip | 仍插声卡粉色 Mic In，不动 |
| — | CTS# 经 **1 kΩ** 上拉到模块 3V3 |

![CH340 接线原理图](docs/硬件接线-原理图.svg)

- 电气上：未按下 = CTS 高、按下 = CTS 低。软件默认就按这个极性触发；
  若你的接法相反（加了 NPN 反相、或光耦），在软件里打开 **"信号取反"** 即可，不用改硬件。
- 若上拉不够强（声卡 Ring 上有 ~1.9 V 偏置），把上拉降到 1 kΩ 以下，或加 NPN 反相 / 光耦隔离。
- 手头没有万用表也不至于接错：先用 `keybridge.exe --monitor COM3 --seconds 15` 看电平，
  空闲 `CTS=0`、按下 `CTS=1` 即为正确。

### 读的是哪个针

| 默认 | 可改 | 说明 |
|---|---|---|
| **CTS#** | DSR# / DCD# / RI# | CTS# 是 CH340E 上唯一可读的握手输入（按键把它拉低） |

RTS# 是输出线，Windows 串口 API 读不到；界面里的 `RTS → DSR` 只是说明"选它就读 DSR#"。
**CH340E 只有 CTS#**；要用 DSR#/DCD#/RI# 得换 CH340G/B/C 这类把对应针引出的模块。
接线：对应针 1 kΩ 上拉到 3V3、共地；按键把线拉到 GND（默认按下=低电平）。

### 关于 RTS

Windows 串口 API 只能**读** CTS、DSR、DCD、RI；**RTS# 和 DTR# 是输出线，读不到**。
因此：

- 选 **CTS** → 读 CTS#（CH340E 唯一可读的握手输入，推荐）。
- 选 **RTS** → 实际读 **DSR#**（需要模块/芯片引出 DSR 引脚；CH340E 没有）。
  若模块没有 DSR，可在高级设置里把实际读取线改成 DCD/RI。

---

## 安装与使用

### 用发布版（推荐）

1. 到 [Releases](../../releases) 下载 `KeyBridge-<version>-win64.zip`（或单独下载
   `keybridge.exe` + `WebView2Loader.dll`），解压到**同一个文件夹**（例如 `D:\KeyBridge`）。
2. 先装 CH340 驱动（[CH341SER](https://www.wch.cn/downloads/CH341SER_EXE.html)），
   设备管理器里能看到 `USB-SERIAL CH340 (COMx)`。
3. 双击 `keybridge.exe`：
   - 首次引导：选触发引脚（CTS）→ 录制快捷键 → 设置防抖/取反/模式；
   - 顶部默认自动连接 CH340，按麦克风按键即发送快捷键；
   - 关闭窗口 → 隐藏到托盘；托盘菜单可"打开设置 / 暂停触发 / 退出"。
4. **退出时程序会释放所有按下的键**，不会卡键。

> 从网上下载的 exe 首次运行可能被 SmartScreen 拦（"无法识别的应用"）。点"更多信息 → 仍要运行"，
> 或右键 exe → 属性 → 勾选"解除锁定"。本仓库发布物**未做代码签名**，请用 Release 里的
> `SHA256SUMS.txt` 校验文件完整性。

更口头的版本见 [docs/使用说明.txt](docs/使用说明.txt)（随 zip 一起分发）。

### 配置文件

`%APPDATA%\KeyBridge\config.json` —— 原子写入，损坏时自动备份为 `config.broken-*.json`
并回退默认配置。旧版本配置（含 `name`、双通道）启动时自动迁移。

---

## 从源码构建

前端是纯静态文件（`ui/`），编译期嵌入 exe；改完前端需要重新 `cargo build`。

### Windows 原生

```powershell
cd src-tauri
cargo build --release
# 产物：src-tauri\target\release\keybridge.exe
```

需要 Rust 1.82+，以及 WebView2 运行时（Win10 1803+ 一般已内置）。

### Linux 交叉编译 Windows x64

```bash
source scripts/env.sh                          # Rust + x86_64-pc-windows-gnu + llvm-mingw
cd src-tauri
cargo check  --target x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# 产物：.toolchain/target/x86_64-pc-windows-gnu/release/keybridge.exe
```

`scripts/env.sh` 会按自身位置推断仓库根目录（也可用 `WS=/path/to/repo` 覆盖），
所有工具链与产物都落在仓库内的 `.toolchain/`（已 gitignore）。它同时给编译加了
`--remap-path-prefix`，把本机绝对路径从产物里抹掉 —— 否则 `strings keybridge.exe`
能看到构建机的 `/home/<user>/...` 路径。

打包成品：

```bash
scripts/build.sh      # 编译 + 复制 exe/WebView2Loader.dll 到 share/
scripts/package.sh    # 生成 dist/KeyBridge-<version>-win64.zip
scripts/gen_icons.py  # 重新生成键帽图标（需要 Pillow）
```

### 只改界面看效果

不用编译：浏览器直接打开 `ui/index.html`（没有 Tauri 环境时自动回退 mock 后端），
或 `ui/index.html?mock=1&ready=1` 跳过引导直接看主界面。

---

## 命令行排查（不用打开界面）

```powershell
keybridge.exe --selftest                    # 核心逻辑自检（防抖/键表/冲突/串口枚举/极性）
keybridge.exe --list-ports                  # 列出串口，标注 CH340 / VID / PID
keybridge.exe --monitor COM3 --seconds 15   # 实时打印 CTS/DSR/DCD/RI，验证接线与极性
keybridge.exe --send-test KeyA              # 发送单键 A（验证 SendInput 链路）
keybridge.exe --send-test                   # 发送 Ctrl+Shift+M
```

硬件联调请先用 `--monitor` 看极性。它打印的是串口 API 的"有效（asserted）"值：
未按键应为 `CTS=0`（CTS# 为高）、按下变 `CTS=1`（被拉低）；反过来就在界面里打开"信号取反"。

---

## 项目结构

```
src-tauri/            Rust 后端（Tauri 2）
  src/main.rs         入口、单实例、命令行子功能
  src/serial.rs       串口枚举（SetupAPI）与读线
  src/engine.rs       采集线程：采样 → 取反 → 防抖 → 触发
  src/debounce.rs     防抖状态机
  src/keys.rs         键表 + SendInput 注入
  src/conflict.rs     快捷键冲突探测
  src/config.rs       配置读写与迁移
  src/tray.rs         托盘图标与菜单
  src/autostart.rs    HKCU Run 开机自启
  src/elevation.rs    管理员权限探测
ui/                   纯静态前端（IPC 抽象 + 渲染 + mock 后端）
docs/                 架构、IPC 契约、测试指南、硬件接线、截图
scripts/              构建、打包、图标生成
```

细节：架构与模块契约见 [docs/ARCH.md](docs/ARCH.md)，IPC 数据结构见 [docs/IPC.md](docs/IPC.md)，
测试清单见 [docs/TESTING.md](docs/TESTING.md)。

---

## 运行环境

- Windows 10/11 x64（需要系统自带 WebView2 运行时，Win10 1803+ 通常已内置）
- CH340 串口模块（CH340E / CH340G 等均可，只要引出 CTS# 或 DSR#）
- CH340 需要厂商驱动（`CH341SER.EXE`），装好才有 COM 口

---

## 已知限制

- 冲突检测只能发现 **通过 `RegisterHotKey` 注册的全局热键** 和内置系统保留键；
  普通程序内部的快捷键（如 Ctrl+C）不会被判为冲突（也不影响使用）。
- KeyBridge 用 `SendInput` **发送**按键，不是注册热键；因此触发时如果目标程序没在前台，
  快捷键会发给当前前台窗口（这是"模拟键盘"的正常行为）。
- 游戏 / DirectInput 程序如不识别，请在设置里把发送方式改成 **扫描码**。
- 硬件链路（电平、抖动）因模块和接线而异，请按 [docs/硬件接线.md](docs/硬件接线.md) 验证。

---

## 版本记录

### 0.2.1

- **默认极性修正**：取反关闭时，按下即触发、松开即释放；只有打开"信号取反"才反相。
  之前 0.2.0 的默认映射是反的，会出现"按下不触发、松开发送 / 按键粘住"的现象。
- **去掉通道编号与名称**：单通道后不再显示"通道 1 / 麦克风按键"，界面、日志、托盘通知
  统一不再出现编号和名称。
- **日志移到右栏**："运行日志"从底部通栏移到右侧"工作方式"下方，自适应填满右栏。
- 卡片 `raw → stable` 改为显示"按下 / 松开"，不再用容易和电气高低混淆的"高 / 低"。

从 0.2.0 升级：退出旧版 → 用新 zip 里的 `keybridge.exe` + `WebView2Loader.dll` 覆盖旧文件 →
重新启动。`config.json` 自动迁移（旧配置里的 `name`、多余通道会被忽略/裁掉），快捷键、防抖、
开机自启等设置全部保留。由于 0.2.0 的"信号取反"布尔含义与 0.2.1 相反，升级时会自动把该值
翻转一次并立即写回。exe 文件名仍为 `keybridge.exe`，所以旧的开机自启项无需重设。

### 0.2.0

- 双通道改为单通道：界面只保留 1 路输入，旧双通道配置自动迁移保留第 1 路。
- 新增"开机自启动"（默认关，HKCU Run，登录后静默进托盘，无需管理员）。
- 新增管理员权限检测与"以管理员身份重启"。

---

## 许可

[MIT](LICENSE)。可以自由使用、修改、分发，保留版权与许可声明即可。
