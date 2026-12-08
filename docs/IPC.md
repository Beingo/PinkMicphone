# KeyBridge 前端 ↔ Rust IPC 契约

前端是**纯静态**文件（`ui/index.html` + `ui/app.js` + `ui/styles.css`），由 Tauri 编译期嵌入 exe，
**没有 npm / 打包步骤**。`tauri.conf.json` 里 `app.withGlobalTauri = true`，因此前端直接使用：

```js
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
```

> 前端必须实现一个 `api` 抽象层：当 `window.__TAURI__` 不存在时回退到 `ui/mock.js`，
> 以便在普通浏览器里（`?mock=1`）开发与截图。`mock.js` 与前端一起维护，
> 数据形状必须与本文档一致。

---

## 1. 类型（JSON，camelCase）

### 1.1 Config

```jsonc
{
  "version": 3,
  "serial": {
    "portName": "COM3",        // null = 自动选择 CH340
    "autoConnect": true,
    "invert": false,            // 全局取反；false=有效电平即按下
    "debounceMs": 15,           // 1..300
    "pollIntervalMs": 2,        // 1..20（高级）
    "baudRate": 9600
  },
  "channels": [                 // 固定 1 条（id=1）；旧配置的多余通道会被裁掉
    {
      "id": 1,
      "enabled": true,
      "source": "cts",          // "cts" | "rts"（用户视角，首次选择）
      "readLine": null,          // null = 自动（cts→cts，rts→dsr）；高级可写 "cts"|"dsr"|"dcd"|"ri"
      "keys": [                  // 1..3 个，修饰键在前
        { "code": "ControlLeft", "label": "Ctrl", "vk": 17, "scan": 29, "extended": false, "modifier": true },
        { "code": "KeyM", "label": "M", "vk": 77, "scan": 50, "extended": false, "modifier": false }
      ],
      "mode": "momentary"        // "momentary"（点动）| "toggle"（点开点关）
    },
  ],
  "app": {
    "closeToTray": true,
    "notification": true,
    "sound": false,
    "startMinimized": false,
    "sendMode": "vk",            // "vk" | "scan"
    "paused": false,
    "autostart": false,          // 开机自启动（HKCU Run，登录后静默进托盘）
    "setupCompleted": false,     // 首次引导是否完成
    "logLimit": 80
  }
}
```

> `version` 3 对应 0.2.1。读取 0.2.0（version 2）的配置时，会翻转一次
> `serial.invert` 并立即写回 version 3（0.2.0 的取反布尔含义与 0.2.1 相反），
> 同时丢弃旧 `name` 字段、裁掉多余通道。

### 1.2 Runtime 快照

```jsonc
{
  "serialStatus": "online",      // "disconnected" | "connecting" | "online" | "error"
  "portName": "COM3",
  "error": null,                  // 字符串，出错时显示
  "lines": { "cts": false, "dsr": true, "dcd": true, "ri": true, "rts": true }, // 串口 API 原始有效状态；rts 为输出线状态
  "channels": [
    { "id": 1, "readable": true, "raw": false, "stable": false, "latched": false, // raw/stable 均为“按下”状态
      "lastTriggerAt": 1765000000000, "lastError": null }
  ],
  "paused": false,
  "configPath": "C:\\Users\\<user>\\AppData\\Roaming\\KeyBridge\\config.json",
  "version": "0.2.1",
  "elevated": false,               // 当前进程是否管理员（目标程序提权时需要）
  "simulated": false
}
```

### 1.3 LogEntry

```jsonc
{ "at": 1765000000000, "level": "info", "text": "已连接 COM3（CTS 空闲）" }
// level: "info" | "warn" | "error" | "trigger"
```

### 1.4 ConflictReport

```jsonc
{ "level": "warn", "kind": "registeredByOther", "message": "该组合已被其他程序注册为全局热键（可能仍可用，但会被抢）" }
// level: "none" | "info" | "warn" | "error"
// kind:  "ok" | "duplicate" | "systemReserved" | "registeredByOther" | "singleModifier" | "unsupported"
```

---

## 2. Commands（`invoke`）

| 命令 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `get_state` | — | `{ config, runtime }` | 启动/刷新时调用 |
| `save_config` | `{ config }` | `{ config, runtime }` | 校验 + 落盘 + 生效；返回校正后的 config |
| `list_ports` | — | `PortInfo[]` | `{ name, friendlyName, vid, pid, isCh340 }` |
| `connect` | `{ port?: string }` | `{ runtime }` | 不传则用配置里的 portName / 自动 CH340 |
| `disconnect` | — | `{ runtime }` | |
| `probe_hotkey` | `{ keys, channelId }` | `ConflictReport` | 用于录制弹窗的即时校验 |
| `set_paused` | `{ paused }` | `{ runtime }` | 顶部“暂停触发” |
| `simulate_press` | `{ channelId }` | `{ runtime }` | 调试：模拟稳定按下（不依赖硬件） |
| `simulate_release` | `{ channelId }` | `{ runtime }` | 调试：模拟稳定松开 |
| `get_key_catalog` | — | `KeyStroke[]` | 按键选择表（前端也可自己校验 code） |
| `get_logs` | — | `LogEntry[]` | 最近日志 |
| `clear_logs` | — | `{}` | |
| `hide_window` | — | `{}` | 隐藏到托盘 |
| `quit_app_cmd` | — | `{}` | 退出（释放所有按下的键） |
| `restart_as_admin` | — | `{}` | 弹 UAC 以管理员重启（成功后旧进程退出） |

所有命令失败时 `invoke` 会 reject 一个字符串；前端用 `try/catch` 显示 toast。

---

## 3. Events（`listen`）

| 事件名 | payload | 触发时机 |
|---|---|---|
| `runtime://changed` | `{ runtime }` | 连接状态 / 暂停 / 任一通道状态变化（可高频，前端自行节流） |
| `signal://changed` | `{ channelId, raw, stable, readable, at }` | 原始电平或稳定电平变化 |
| `trigger://fired` | `{ channelId, action, hotkeyLabel, mode, at }` | **已接受**的触发（`action` 为 `"pressed"`/`"released"`/`"latched"`/`"unlatched"`） |
| `config://changed` | `{ config }` | 配置被托盘菜单等外部来源修改 |
| `log://entry` | `{ entry }` | 新日志 |
| `tray://action` | `{ action }` | 托盘菜单动作（`"show"`/`"pause"`/`"quit"`），窗口可见时同步 UI |

---

## 4. 前端必须实现的交互

1. **首次引导**（`config.app.setupCompleted === false`）：
   - 第 1 步：为“输入 1”选择触发引脚：**CTS** 或 **RTS**。
     选择 RTS 时必须显示说明：*RTS# 是输出线，Windows 读不到；实际将读取 DSR#，
     需要模块引出 DSR/DCD 引脚。若使用的是 CH340E（只有 CTS#），请选 CTS。*
   - 第 2 步：为“输入 1”录制快捷键（1~3 键，可跳过）。
   - 第 3 步：设置防抖（默认 15ms）、取反开关、触发模式；完成后
     `app.setupCompleted = true`。
2. **快捷键录制**：模态框内监听 `keydown`；Esc 取消；最多 3 键；显示键帽 chips；
   每次变化调用 `probe_hotkey` 展示冲突提示；确认后写回通道。
3. **冲突提示**：保存前若快捷键报告 `level >= warn`，弹确认框（“仍然保存/返回修改”）。
   卡片上常驻冲突徽标。
4. **实时信号**：顶部连接卡片展示 CTS/DSR/DCD/RI 四个指示点 + RTS 输出状态；
   卡片展示 `raw → stable`（按下/松开）与“最近触发”。
5. **串口选择**：下拉列出 `list_ports` 结果，CH340 标 `CH340` 徽标；支持刷新、连接/断开、
   自动连接开关。
6. **取反开关**：全局，默认关闭=按下触发；硬件反相（NPN/光耦）时打开。
7. **防抖**：滑杆 + 数字输入（1–300ms），说明“锅仔片抖动大时适当加大”。
8. **模式**：点动 / 点开点关 分段控件，附一句说明区别。
9. **实际读取线**：用户选 `RTS` 时显示 `RTS → DSR`（实际读 DSR#）；若 `readLine` 不可读，
   显示红色警告并禁用启用开关。
10. **托盘设置**：关闭窗口隐藏到托盘、Windows 通知、提示音、启动最小化、发送方式（VK/扫描码）。
11. **调试面板**：每路“模拟按下/松开”按钮；串口未连接时也可验证快捷键输出是否正常。
12. **日志**：最近 N 条，按级别着色，支持清空。
13. **窗口行为**：右上角“隐藏到托盘”按钮调用 `hide_window`。

---

## 5. 视觉要求

- 深色主题（默认），主色 `#22d3ee`（青），危险 `#f87171`，成功 `#34d399`，警告 `#fbbf24`。
- 背景 `#0b1220`，卡片 `#111a2b`，描边 `rgba(148,163,184,.16)`，圆角 14px，
  字体 `"Segoe UI", "Microsoft YaHei UI", system-ui`，正文 13–14px。
- 顶部：应用名 + 版本 + 连接状态 pill + 暂停开关 + 隐藏到托盘按钮。
- 主体两栏：左侧“设备与信号”，右侧“输入通道 + 工作方式 + 运行日志”，左右两栏底部对齐。
- 键帽 chip：等宽字体、深色底、顶部 1px 高光，尺寸统一。
- 所有交互有 hover / focus / disabled 状态；不使用外部 CDN（离线可用、无网络请求）。
- 中文文案，专业、简洁；不要出现“示例/占位”字样。

---

## 6. 前端自查

- `?mock=1` 在浏览器里可完整点通：引导、录制、冲突提示、模式切换、日志、深色样式。
- 无 `console.error`；所有 invoke 都有错误处理（toast）。
- `ui/` 下不得引用任何外部资源（不得出现 `http://` / `https://` 资源引用）。
- 文件结构：`ui/index.html`、`ui/styles.css`、`ui/app.js`、`ui/mock.js`（可选拆分 `ui/keys.js`）。
