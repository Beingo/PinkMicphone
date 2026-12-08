# KeyBridge 架构与模块契约

> 目标：把 CH340 的一路按键电平（CTS# 等调制解调器输入线）经**软件防抖**、**取反**后，
> 映射成 Windows 快捷键（单键 / 2 键 / 3 键组合），支持**点动**与**点开点关**，
> 常驻托盘、关闭窗口即隐藏。

## 1. 目录

```
src-tauri/
  Cargo.toml            # Rust 依赖（tauri 2, serialport, windows）
  build.rs              # tauri-build
  tauri.conf.json       # 窗口/托盘/前端资源（前端产物在 ../ui）
  capabilities/         # Tauri 权限
  icons/                # 键帽图标（脚本生成：scripts/gen_icons.py）
  src/
    main.rs             # 入口、单实例、命令行子功能（--selftest/--monitor/...）
    model.rs            # 领域模型（配置、运行时快照、日志、冲突报告）
    config.rs           # 配置读写、原子落盘、旧版本迁移
    debounce.rs         # 防抖状态机（点动 / 点开点关）
    serial.rs           # 串口枚举（SetupAPI）/ 打开 / 读调制解调器状态线
    keys.rs             # 键表 + SendInput 注入（虚拟键 / 扫描码）
    conflict.rs         # 快捷键冲突探测（保留键 / 已注册全局热键 / 应用内重复）
    engine.rs           # 采集线程：采样 → 取反 → 防抖 → 触发
    state.rs            # 共享状态 / 事件日志
    commands.rs         # Tauri IPC 命令
    tray.rs             # 托盘图标与菜单
    autostart.rs        # HKCU Run 开机自启
    elevation.rs        # 管理员权限探测
ui/                     # 前端（纯静态，编译期嵌入 exe）
scripts/                # env.sh / build.sh / package.sh / gen_icons.py
docs/                   # 本文档、IPC 契约、测试指南、硬件接线
```

## 2. 运行模型（线程）

```
┌──────────────┐   poll_interval_ms (默认 2ms)   ┌───────────────────────┐
│  engine 线程  │◀───────────────────────────────▶│ serial::SerialHandle  │
│  (单个线程)   │   read_lines() → LineBits        │  串口句柄（打开/关闭）  │
│              │                                  └───────────────────────┘
│ 每 tick:     │
│  1. 处理命令  │  ← mpsc::Receiver<EngineCmd>
│  2. 采样      │
│  3. 取反      │  serial.invert
│  4. 防抖      │  debounce::Debouncer（1 路，可配 ms；0.2.0 起固定单通道，0.2.1 修正默认极性）
│  5. 触发      │  keys::KeySender（点动/点开点关）
│  6. 发事件    │  → AppHandle.emit（前端 / 托盘 / 通知）
└──────┬───────┘
       │ Arc<Mutex<RuntimeSnapshot>>
       ▼
   命令层（commands.rs）/ 托盘（tray.rs）/ 主窗口（Tauri）
```

- **串口全部在 engine 线程里操作**（打开、采样、关闭都在同一线程），不做跨线程句柄共享。
- 命令通过 `std::sync::mpsc` 投递到 engine；engine 每 tick 非阻塞地排空命令队列。
- 采样周期 `poll_interval_ms`（1..=20ms，默认 2ms）同时决定防抖判断的粒度。
- 防抖**不阻塞**：`Debouncer::update` 每次传入当前时间与当前电平，返回是否产生稳定边沿。
- 断开/退出/暂停/改配置时，engine 必须 `release_all()`，避免按键卡死。

## 3. 关键语义

### 3.1 信号取反
`SerialSettings::invert` 是全局开关：`raw = asserted XOR invert`（`asserted` 为串口 API 返回的
线有效状态，CTS# 被拉低即 true）。取反发生在**防抖之前**，因此防抖看到的就是逻辑电平
（按下 = true）；默认 `invert=false` 时 `raw = asserted`。

### 3.2 防抖
- `debounce_ms` 默认 15ms，范围 1..=300，全局统一（单路）。
- 规则：电平连续稳定 `debounce_ms` 才被接受；抖动小于该时间的跳变被吞掉。
- 按下与松开都防抖（同一个时间参数）。

### 3.3 触发源
- 用户视角的来源只有两种：`cts` 与 `rts`（首次创建时由用户选择）。
- 实际读取线：`cts → CTS`，`rts → DSR`（**RTS# 是输出线，Windows 串口 API 无法读取**。
  选择 RTS 时前端必须提示“需要模块引出 DSR#，否则触发线不可用”；高级设置可把
  `readLine` 改成 `cts/dsr/dcd/ri` 任一条）。
- `LineSource::Rts` 本身 `readable() == false`：若用户把 `readLine` 直接设成 `rts`，
  该通道运行时视为“不可用”，前端给出红色提示。

### 3.4 点动 / 点开点关
- **点动（Momentary）**：稳定“按下”边沿 → 按顺序按下所有键并保持；稳定“松开”边沿 → 逆序释放。
  适合 PTT（按住说话）。
- **点开点关（Toggle）**：第 1 次稳定“按下”边沿 → 按下所有键并锁存；第 2 次稳定“按下”边沿 → 释放。
  松开边沿不动作。
- 两种模式都必须支持 1/2/3 键组合，修饰键（Ctrl/Alt/Shift/Win）视为普通键参与按下顺序。

### 3.5 快捷键冲突
Windows 没有“枚举系统/其它程序已注册热键”的公开 API，采用三层判断：
1. **应用内重复**：同一路快捷键重复（当前单通道下不会触发）→ `error/duplicate`。
2. **系统保留**：内置表（Win+L、Win+D、Alt+Tab、Ctrl+Alt+Del…）→ `warn/systemReserved`。
3. **全局热键占用探测**：在隐藏消息窗口上用 `RegisterHotKey` 试探，`ERROR_HOTKEY_ALREADY_REGISTERED(1409)`
   → `warn/registeredByOther`；其它失败 → `info/unsupported`；成功 → 立即 `UnregisterHotKey`。
4. 单键为修饰键（如只绑 Ctrl）→ `info/singleModifier`。

> 说明：KeyBridge 用 `SendInput` **发送**按键，不是注册热键，所以探测成功不代表发送时
> 别的程序不会响应；探测失败也不阻断使用（用户可自行确认）。前端在保存前展示报告，
> 允许“仍然保存”。

## 4. 模块契约（Rust 后端）

### 4.1 `debounce.rs`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge { Pressed, Released }

#[derive(Debug, Clone)]
pub struct Debouncer { /* stable: bool, candidate: bool, since: Instant */ }

impl Debouncer {
    /// 用初始电平创建；初始电平不产生边沿。
    pub fn new(initial: bool, now: Instant) -> Self;
    /// 喂入原始电平与当前时间；接受新电平返回 Some(Edge)，否则 None。
    pub fn update(&mut self, raw: bool, debounce_ms: u32, now: Instant) -> Option<Edge>;
    pub fn stable(&self) -> bool;
    /// 强制重置（换端口/改取反时调用），不产生边沿。
    pub fn reset(&mut self, level: bool, now: Instant);
}
```

单元测试：抖动序列不触发；稳定越过阈值只触发一次；按住不重复触发；松开防抖；`debounce_ms=1` 语义。

### 4.2 `serial.rs`

```rust
pub fn list_ports() -> Vec<crate::model::PortInfo>;

pub struct SerialHandle { /* ... */ }

impl SerialHandle {
    /// 打开并配置串口（8N1、无流控）。失败返回中文错误信息。
    pub fn open(name: &str, baud: u32) -> Result<Self, String>;
    pub fn name(&self) -> &str;
    /// 读取全部调制解调器输入线；任何 IO 错误返回 Err（engine 据此断开重连）。
    pub fn read_lines(&mut self) -> Result<crate::model::LineBits, String>;
    pub fn set_rts(&mut self, level: bool) -> Result<(), String>;
    pub fn rts(&self) -> bool;
}
```

- 枚举：`serialport::available_ports()` 拿 COM 名；用 SetupAPI（`GUID_DEVINTERFACE_COMPORT`）
  补全友好名与 VID/PID，`VID == 0x1A86` 标记 `is_ch340`。SetupAPI 不可用时降级（`None`），
  绝不允许 panic；`list_ports` 必须是幂等的只读操作。
- `read_lines`：`read_clear_to_send` / `read_data_set_ready` / `read_carrier_detect` /
  `read_ring_indicator`；`rts` 字段回填 `Some(self.rts)`（输出线，仅展示）。
- 打开时设置超时（读超时 ~50ms），设置 RTS 默认高电平不影响读取。

### 4.3 `keys.rs`

```rust
/// 全量按键目录（给前端做按键选择/校验）。
pub fn catalog() -> Vec<crate::model::KeyStroke>;
pub fn lookup(code: &str) -> Option<crate::model::KeyStroke>;

/// 规范化：去重、修饰键排前、数量 1..=3、校验 code 合法、键码与目录一致。
pub fn normalize(keys: &[crate::model::KeyStroke]) -> Result<Vec<crate::model::KeyStroke>, String>;

pub struct KeySender { /* 记录已按下的键与发送模式 */ }
impl KeySender {
    pub fn new(mode: crate::model::SendMode) -> Self;
    pub fn set_mode(&mut self, mode: crate::model::SendMode);
    /// 按顺序按下；失败返回中文错误。
    pub fn press(&mut self, keys: &[crate::model::KeyStroke]) -> Result<(), String>;
    /// 逆序释放。
    pub fn release(&mut self, keys: &[crate::model::KeyStroke]) -> Result<(), String>;
    /// 释放全部仍被按住的键（安全兜底）。
    pub fn release_all(&mut self);
    pub fn held(&self) -> &[crate::model::KeyStroke];
}
```

- 使用 `SendInput`，一次调用批量提交；`extended` → `KEYEVENTF_EXTENDEDKEY`。
- `SendMode::Vk`：`wVk = vk`；`SendMode::Scan`：`wScan = scan` + `KEYEVENTF_SCANCODE`。
- 任何错误不得 panic；`release_all` 必须在 Drop 兜底路径里也能被调用（显式实现 `Drop`）。
- 键表至少覆盖：A–Z、0–9、F1–F24、方向键、Insert/Delete/Home/End/PgUp/PgDn、
  Backspace/Tab/Enter/Space/Esc、CapsLock、PrintScreen、ScrollLock、Pause、
  NumLock、Numpad0–9、Numpad*、`/`、`-`、`+`、`.`、Ctrl/Alt/Shift/Win 左右、
  以及 `;` `,` `.` `/` `\` `'` `[` `]` `-` `=` 等。`code` 与浏览器 `KeyboardEvent.code` 对齐。

### 4.4 `conflict.rs`

```rust
/// 内置系统保留快捷键（展示用）。combo 形如 "Win+L"。
pub fn reserved_shortcuts() -> &'static [(&'static str, &'static str)];

/// 用 RegisterHotKey 探测是否被其它程序占用。
/// 返回 (level, kind, message)；永不 panic。
pub fn probe(keys: &[crate::model::KeyStroke]) -> crate::model::ConflictReport;

/// 探测窗口的句柄（首次调用时创建隐藏消息窗口；之后返回同一个）。
pub fn probe_hwnd() -> isize;
```

实现要点：
- 隐藏窗口：`RegisterClassW` + `CreateWindowExW`（`HWND_MESSAGE` 父窗口），在**专用线程**里
  跑 `GetMessageW` 循环；句柄存 `OnceLock<isize>`。
- `probe`：把 keys 归一化后拆成 `mods`（Ctrl/Alt/Shift/Win）与唯一非修饰键；
  无修饰键或非修饰键 >1 个时按“无法用 RegisterHotKey 表达”处理（`info/unsupported`）。
- 注册失败 `GetLastError() == 1409` → `warn/registeredByOther`；其它错误 → `info/unsupported`。
- 注册成功后**立即注销**；不要吞掉错误。

## 5. 构建

```bash
source scripts/env.sh          # Rust + llvm-mingw + Windows 目标
cd src-tauri
cargo check --target x86_64-pc-windows-gnu       # 快速检查
cargo build --target x86_64-pc-windows-gnu        # 调试版本
cargo build --release --target x86_64-pc-windows-gnu
```

产物：`.toolchain/target/x86_64-pc-windows-gnu/{debug,release}/keybridge.exe`。
Tauri 前端资源在编译期嵌入 exe（`frontendDist: "../ui"`），因此**改完前端必须重新 cargo build**。
