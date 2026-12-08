# 测试指南（手工）

KeyBridge 是 Windows GUI + 原生串口程序，**自动化测试有限**，主要靠下面四层手工验证：

| 层 | 在哪 | 大概耗时 | 需要硬件 |
|---|---|---|---|
| 1. 编译 | Linux/macOS/WSL 交叉编译 或 Windows 原生 | 5–15 min（首次） | 否 |
| 2. 纯逻辑自检 `--selftest` | Windows | 10 s | 否 |
| 3. GUI 冒烟 | Windows | 5 min | 否（可用模拟按钮） |
| 4. 硬件联调 | Windows + CH340 + 麦克风 | 10 min | **是** |

接线本身见 [`硬件接线.md`](硬件接线.md)。

---

## 1. 编译

### Windows 原生

```powershell
cd src-tauri
cargo build --release
# 产物：src-tauri\target\release\keybridge.exe
```

需要 Rust 工具链 + WebView2（Win10 1803+ 一般自带）+ MSVC 或 GNU 工具链。

### Linux 交叉编译 Windows x64

```bash
source scripts/env.sh          # 由脚本位置推断仓库根目录；也可用 WS=/path/to/repo 覆盖
cd src-tauri
cargo check --target x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

`scripts/env.sh` 期望本机装有：

- `rustup`（含 `x86_64-pc-windows-gnu` target）
- **llvm-mingw**（提供 `x86_64-w64-mingw32-clang` / `windres`）

其余依赖（`rustup` 目录、`cargo` 缓存、构建产物）都落在仓库内的 `.toolchain/`，
不会写到别处；这个目录已被 `.gitignore` 忽略。

打包成品（exe + WebView2Loader.dll + 使用说明 → zip）：

```bash
scripts/build.sh      # 编译并复制到 share/
scripts/package.sh    # 生成 dist/KeyBridge-<version>-win64.zip
```

---

## 2. 纯逻辑自检

不需要任何硬件：

```powershell
keybridge.exe --selftest
```

覆盖项（逐条打印 PASS/FAIL，退出码非 0 表示有失败）：

| 分组 | 检查内容 |
|---|---|
| debounce | 抖动抑制、按下/松开沿触发、点动与点开点关状态机 |
| keys | 键表解析、显示名规范化、非法键拒绝 |
| conflict | 系统保留键（如 `Win+L`）、应用内重复绑定 |
| serial | 串口枚举（无设备时也要正常返回） |
| polarity | 取反开关的极性映射（0.2.1 语义：取反关闭 = 按下触发） |
| autostart | 开机自启注册表读写（只读探测，失败不影响退出码判定其它项） |

期望：所有项 `PASS`。

---

## 3. 命令行排查（不用打开界面）

```powershell
keybridge.exe --list-ports                  # 列出串口，标注 CH340 / VID / PID
keybridge.exe --monitor COM3 --seconds 15   # 实时打印 CTS/DSR/DCD/RI
keybridge.exe --send-test KeyA              # 发送单键 A
keybridge.exe --send-test                   # 发送 Ctrl+Shift+M
```

`--monitor` 输出示例（数值是 Windows 串口 API 的 **asserted 有效值**，不是引脚电压）：

```
[   240ms] CTS=0 DSR=1 DCD=1 RI=1 RTS=1
[  1830ms] CTS=1 DSR=1 DCD=1 RI=1 RTS=1   ← 按下（CTS# 被拉低）
[  2210ms] CTS=0 DSR=1 DCD=1 RI=1 RTS=1   ← 松开
```

- 空闲 `CTS=0`、按下 `CTS=1` → 标准接法，取反保持关闭。
- 反过来 → 打开"信号取反"。
- 一直不动 → 先查上拉和共地，见 [`硬件接线.md`](硬件接线.md) §10。

抖动明显时能看到 `CTS` 在 0/1 之间快速跳变 —— 这就是把防抖从 15 ms 加大到 30–80 ms 的依据。

---

## 4. GUI 冒烟（无需硬件）

双击 `keybridge.exe`，按下表逐项过：

| # | 操作 | 期望 |
|---|---|---|
| 1 | 首次启动 | 出现三步引导：触发引脚 → 快捷键 → 防抖与模式 |
| 2 | 引导里选 CTS，录 `Ctrl+Shift+M` | 快捷键显示为三个键帽；同一组合无法再被另一路占用 |
| 3 | 主界面 | 显示版本 `v0.2.1`、串口卡片、信号与防抖、输入通道、工作方式、运行日志 |
| 4 | 卡片里的「模拟按下 / 模拟松开」 | 卡片 `raw` 在"按下/松开"间切换，日志出现触发记录（不需要硬件） |
| 5 | 改防抖 / 模式 / 取反 | 约 0.7 s 后右上角显示"已自动应用"，日志出现"已应用配置：…" |
| 6 | 主题按钮 | 循环"跟随系统 / 深色 / 浅色"，选择存 `localStorage`，重启后保持 |
| 7 | 关闭窗口 | 隐藏到托盘，进程仍在；托盘菜单可"打开设置 / 暂停触发 / 退出" |
| 8 | 再次双击 exe | 不出现第二个进程，已有窗口被拉到前台 |
| 9 | 托盘"退出" | 进程消失，没有卡住的修饰键 |
| 10 | 窗口拉到最小尺寸（940×640） | 无横向溢出、无控件遮挡 |

### 浏览器 mock 预览

不装 Rust / 不编译也能看界面：

- 直接双击 `ui/index.html`（没有 Tauri 环境时自动回退 mock 后端）
- 或加参数强制模拟：`ui/index.html?mock=1`，跳过引导用 `?mock=1&ready=1`

mock 模式下 `hide_window` / `quit_app` 只写日志，串口数据是模拟的。

---

## 5. 硬件联调清单（需要 CH340 + 麦克风锅仔片）

接线见 [`硬件接线.md`](硬件接线.md)。

| # | 操作 | 期望 |
|---|---|---|
| 0 | `keybridge.exe --list-ports` | 能看到 CH340 的 COM 口与 `VID_1A86` |
| 1 | 插上 CH340 打开软件 | 自动连接，状态"已连接"，端口名正确 |
| 2 | 未按键 | `--monitor` 显示 `CTS=0`；卡片显示"松开"；无触发 |
| 3 | 按住按键（点动） | 快捷键按下并保持；托盘图标闪为按下样式 |
| 4 | 松开按键 | 快捷键释放，不残留 |
| 5 | 切"信号取反" | 默认关闭时按下触发、松开释放；打开后极性反转（适配 NPN/光耦） |
| 6 | 点开点关 | 按一次锁定，再按一次释放 |
| 7 | 防抖 1 ms 对比 80 ms | 1 ms 时轻触容易连触发；加大后稳定单次 |
| 8 | 单键 / 2 键 / 3 键组合 | 目标程序（记事本、OBS、语音软件）能收到 |
| 9 | 冲突检测 | 绑 `Win+L` 提示系统保留；绑已被占用的全局热键提示冲突 |
| 10 | 拔掉 CH340 | 显示断开 + 错误信息，插回能自动重连，且不残留按键 |
| 11 | 目标程序以管理员运行 | 普通权限下收不到键 → "以管理员身份重启"后正常 |
| 12 | 开机自启动 | 勾选后 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 出现 `"<exe>" --minimized`；取消即消失；`--minimized` 启动无窗口 |
| 13 | 旧配置迁移 | 旧版 `config.json`（含 `name`、双通道）启动后只剩 1 路，原第 1 路绑定的快捷键保留 |

---

## 6. 回归项（每次改动都过一遍）

- 改配置（端口 / 取反 / 防抖 / 模式）后 1 s 内生效，不会因重连误触发一次。
- 程序退出后任务管理器无残留 `keybridge.exe`，系统没有卡住的修饰键。
- 重复双击 exe：第二个进程立即退出，已有实例窗口被拉到前台。
- `config.json` 被手工改坏后启动：自动备份为 `config.broken-*.json` 并回退默认配置。
- 深色 / 浅色主题下布局一致，无滚动条错位或遮挡。

---

## 7. 报告问题

提 issue 时请附上：

1. Windows 版本、是否管理员；
2. `keybridge.exe --list-ports` 与 `--monitor` 的完整输出；
3. 接线方式（哪根线接哪个针、上拉阻值、是否共地），最好有照片；
4. 界面截图与 `%APPDATA%\KeyBridge\config.json`（**贴之前把里面无关内容删掉**）。
