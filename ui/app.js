/* KeyBridge 前端逻辑
 * 纯静态：无构建、无依赖；通过 Tauri 注入的 window.__TAURI__ 调用后端，
 * 在普通浏览器里自动回退到 window.KeyBridgeMock（?mock=1 可强制模拟）。
 */
(function () {
  'use strict';

  const COMMAND_LABELS = {
    get_state: '读取状态',
    save_config: '保存配置',
    list_ports: '枚举串口',
    connect: '连接串口',
    disconnect: '断开串口',
    probe_hotkey: '检测快捷键',
    set_paused: '切换暂停',
    simulate_press: '模拟按下',
    simulate_release: '模拟松开',
    get_key_catalog: '读取按键目录',
    get_logs: '读取日志',
    clear_logs: '清空日志',
    hide_window: '隐藏窗口',
    quit_app: '退出程序',
    quit_app_cmd: '退出程序',
    restart_as_admin: '以管理员身份重启'
  };

  const LEVEL_TEXT = { info: '信息', warn: '警告', error: '错误', trigger: '触发' };
  const CONFLICT_TEXT = { none: '可用', info: '提示', warn: '警告', error: '冲突' };
  const CONFLICT_BADGE = {
    none: 'badge-success',
    info: 'badge-info',
    warn: 'badge-warn',
    error: 'badge-danger'
  };

  const DEFAULT_CONFIG = {
    version: 1,
    serial: {
      portName: null,
      autoConnect: true,
      invert: false,
      debounceMs: 15,
      pollIntervalMs: 2,
      baudRate: 9600
    },
    channels: [
      { id: 1, enabled: true, source: 'cts', readLine: null, keys: [], mode: 'momentary' }
    ],
    app: {
      closeToTray: true,
      notification: true,
      sound: false,
      startMinimized: false,
      autostart: false,
      sendMode: 'vk',
      paused: false,
      setupCompleted: false,
      logLimit: 80
    }
  };

  const state = {
    api: null,
    apiMode: 'mock',
    config: null,
    savedConfig: null,
    runtime: null,
    ports: [],
    logs: [],
    reports: { 1: null },
    catalog: new Map(),
    dirty: false,
    saving: false,
    autoSaveTimer: null,
    autoBlocked: false,
    busy: { connect: false, ports: false, pause: false },
    subscribed: false
  };

  const ui = { cards: {}, portSignature: '', lastRenderErrorAt: 0 };
  const wizard = { open: false, step: 1, baseline: null };
  const recorder = {
    open: false,
    channelId: 1,
    keys: [],
    report: null,
    seq: 0,
    notice: '',
    returnFocus: null
  };
  const confirmState = { open: false, resolve: null };
  let restartPending = false;
  const pendingParts = new Set();
  let rafHandle = 0;

  /* ===== 基础工具 ===== */

  function $(selector, root) {
    return (root || document).querySelector(selector);
  }

  function $$(selector, root) {
    return Array.prototype.slice.call((root || document).querySelectorAll(selector));
  }

  function clone(value) {
    return JSON.parse(JSON.stringify(value));
  }

  function clampInt(value, min, max, fallback) {
    const n = Number(value);
    if (!Number.isFinite(n)) return fallback;
    return Math.min(max, Math.max(min, Math.round(n)));
  }

  function normalizeError(err) {
    if (typeof err === 'string') return err;
    if (err && typeof err.message === 'string') return err.message;
    try {
      return JSON.stringify(err);
    } catch (error) {
      return '未知错误';
    }
  }

  function pad2(n) {
    return n < 10 ? '0' + n : String(n);
  }

  function formatTime(timestamp) {
    const date = new Date(Number(timestamp) || Date.now());
    return pad2(date.getHours()) + ':' + pad2(date.getMinutes()) + ':' + pad2(date.getSeconds());
  }

  function relativeTime(timestamp) {
    const at = Number(timestamp);
    if (!at) return '—';
    const diff = Date.now() - at;
    if (diff < 2000) return '刚刚';
    if (diff < 60000) return Math.floor(diff / 1000) + ' 秒前';
    if (diff < 3600000) return Math.floor(diff / 60000) + ' 分钟前';
    if (diff < 86400000) return Math.floor(diff / 3600000) + ' 小时前';
    const date = new Date(at);
    return pad2(date.getMonth() + 1) + '-' + pad2(date.getDate()) + ' ' + pad2(date.getHours()) + ':' + pad2(date.getMinutes());
  }

  function levelClass(level) {
    if (level === 'error') return 'is-error';
    if (level === 'warn') return 'is-warn';
    if (level === 'info') return 'is-info';
    return 'is-ok';
  }

  function badgeClass(level) {
    return CONFLICT_BADGE[level] || 'badge-ghost';
  }

  // 冲突报告的展示文本：ok 级别不重复加前缀
  function reportText(report) {
    if (!report) return '';
    const prefix = report.level === 'none' ? '' : (CONFLICT_TEXT[report.level] || '检测结果') + '：';
    return prefix + report.message;
  }

  function fillPercent(value) {
    return ((clampInt(value, 1, 300, 15) - 1) / 299 * 100).toFixed(1) + '%';
  }

  // 轻提示，失败与成功操作都用它反馈
  function toast(message, level) {
    const host = document.getElementById('toasts');
    if (!host) return;
    const node = document.createElement('div');
    node.className = 'toast ' + (level || 'info');
    node.textContent = String(message);
    host.appendChild(node);
    while (host.children.length > 4) host.removeChild(host.firstElementChild);
    window.setTimeout(function () {
      if (node.parentNode) node.parentNode.removeChild(node);
    }, 3600);
  }

  /* ===== 主题（跟随系统 / 深色 / 浅色） ===== */

  const THEME_KEY = 'keybridge.theme';
  const THEME_ORDER = ['system', 'dark', 'light'];
  const themeState = { preference: 'system' };

  // 读取上次选择的主题偏好
  function readThemePreference() {
    try {
      const saved = window.localStorage.getItem(THEME_KEY);
      if (THEME_ORDER.indexOf(saved) >= 0) return saved;
    } catch (error) {
      // 隐私模式下 localStorage 不可用时按跟随系统处理
    }
    return 'system';
  }

  // 当前系统是否偏好浅色
  function systemPrefersLight() {
    try {
      return !!(window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches);
    } catch (error) {
      return false;
    }
  }

  // 把偏好解析成实际主题
  function resolveTheme(preference) {
    return preference === 'system' ? (systemPrefersLight() ? 'light' : 'dark') : preference;
  }

  // 应用主题并同步 html 属性与按钮提示
  function applyTheme(preference, persist) {
    const normalized = THEME_ORDER.indexOf(preference) >= 0 ? preference : 'system';
    themeState.preference = normalized;
    const resolved = resolveTheme(normalized);
    const root = document.documentElement;
    root.setAttribute('data-theme', resolved);
    root.setAttribute('data-theme-pref', normalized);
    if (persist) {
      try {
        window.localStorage.setItem(THEME_KEY, normalized);
      } catch (error) {
        // 存储不可用时只在本次会话生效
      }
    }
    updateThemeButton(normalized, resolved);
  }

  // 更新右上角主题按钮的 tooltip / aria-label
  function updateThemeButton(preference, resolved) {
    const button = document.getElementById('theme-btn');
    if (!button) return;
    const text = preference === 'system'
      ? '主题：跟随系统（当前' + (resolved === 'light' ? '浅色' : '深色') + '）'
      : (preference === 'dark' ? '主题：深色' : '主题：浅色');
    button.title = text + '，点击切换';
    button.setAttribute('aria-label', text + '，点击切换');
  }

  // 循环切换：跟随系统 → 深色 → 浅色
  function cycleTheme() {
    const index = THEME_ORDER.indexOf(themeState.preference);
    const next = THEME_ORDER[(index + 1) % THEME_ORDER.length];
    applyTheme(next, true);
    const text = next === 'system' ? '跟随系统' : (next === 'dark' ? '深色' : '浅色');
    toast('主题已切换为' + text, 'info');
  }

  // 初始化主题，并监听系统主题变化
  function initTheme() {
    themeState.preference = readThemePreference();
    applyTheme(themeState.preference, false);
    if (!window.matchMedia) return;
    const media = window.matchMedia('(prefers-color-scheme: light)');
    const onChange = function () {
      if (themeState.preference === 'system') applyTheme('system', false);
    };
    if (typeof media.addEventListener === 'function') media.addEventListener('change', onChange);
    else if (typeof media.addListener === 'function') media.addListener(onChange);
  }

  /* ===== api 抽象层 ===== */

  function resolveApi() {
    const params = new URLSearchParams(window.location.search);
    const forcedMock = params.get('mock') === '1';
    const tauri = window.__TAURI__;
    if (!forcedMock && tauri && tauri.core && typeof tauri.core.invoke === 'function' && tauri.event && typeof tauri.event.listen === 'function') {
      return {
        mode: 'tauri',
        invoke: function (command, args) {
          return tauri.core.invoke(command, args === undefined ? {} : args);
        },
        on: function (event, handler) {
          try {
            const pending = tauri.event.listen(event, function (payload) {
              handler(payload && payload.payload);
            });
            if (pending && typeof pending.catch === 'function') {
              pending.catch(function (err) {
                toast('订阅事件失败：' + normalizeError(err), 'error');
              });
            }
          } catch (err) {
            toast('订阅事件失败：' + normalizeError(err), 'error');
          }
          return function () {};
        }
      };
    }
    if (window.KeyBridgeMock) {
      return window.KeyBridgeMock.createApi();
    }
    return {
      mode: 'mock',
      invoke: function () {
        return Promise.reject('模拟后端未加载');
      },
      on: function () {
        return function () {};
      }
    };
  }

  // 统一的 invoke 包装：捕获错误并 toast；失败返回 null
  async function call(command, args, options) {
    const opts = options || {};
    try {
      const result = await state.api.invoke(command, args || {});
      // 后端 () 返回在 Tauri 里是 null；统一成 {}，与失败（null）区分开
      return result === undefined || result === null ? {} : result;
    } catch (err) {
      if (!opts.silent) {
        toast((COMMAND_LABELS[command] || command) + '失败：' + normalizeError(err), 'error');
      }
      return null;
    }
  }

  /* ===== 配置与状态 ===== */

  function sanitizeKeys(keys) {
    const list = Array.isArray(keys) ? keys : [];
    const result = [];
    list.forEach(function (key) {
      if (!key || typeof key.code !== 'string') return;
      if (result.length >= 3) return;
      if (result.some(function (item) { return item.code === key.code; })) return;
      const hit = window.KeyBridgeKeys.get(key.code);
      result.push(hit ? clone(hit) : clone(key));
    });
    result.sort(function (a, b) {
      return (b.modifier ? 1 : 0) - (a.modifier ? 1 : 0);
    });
    return result;
  }

  // 防御性补齐后端配置，保证界面不会因缺字段崩溃
  function sanitizeConfig(raw) {
    const source = raw && typeof raw === 'object' ? raw : {};
    const config = clone(DEFAULT_CONFIG);
    config.version = Number(source.version) || 1;

    const serial = source.serial && typeof source.serial === 'object' ? source.serial : {};
    config.serial = {
      portName: typeof serial.portName === 'string' && serial.portName ? serial.portName : null,
      autoConnect: serial.autoConnect !== false,
      invert: !!serial.invert,
      debounceMs: clampInt(serial.debounceMs, 1, 300, 15),
      pollIntervalMs: clampInt(serial.pollIntervalMs, 1, 20, 2),
      baudRate: clampInt(serial.baudRate, 300, 921600, 9600)
    };

    const channels = Array.isArray(source.channels) ? source.channels : [];
    config.channels = [1].map(function (id) {
      const fallback = DEFAULT_CONFIG.channels[id - 1];
      const item = channels.find(function (channel) {
        return channel && Number(channel.id) === id;
      }) || fallback;
      const readLine = ['cts', 'dsr', 'dcd', 'ri', 'rts'].indexOf(item.readLine) >= 0 ? item.readLine : null;
      return {
        id: id,
        enabled: item.enabled !== false,
        source: item.source === 'rts' ? 'rts' : 'cts',
        readLine: readLine,
        keys: sanitizeKeys(item.keys),
        mode: item.mode === 'toggle' ? 'toggle' : 'momentary'
      };
    });

    const app = source.app && typeof source.app === 'object' ? source.app : {};
    config.app = {
      closeToTray: app.closeToTray !== false,
      notification: app.notification !== false,
      sound: !!app.sound,
      startMinimized: !!app.startMinimized,
      autostart: !!app.autostart,
      sendMode: app.sendMode === 'scan' ? 'scan' : 'vk',
      paused: !!app.paused,
      setupCompleted: !!app.setupCompleted,
      logLimit: clampInt(app.logLimit, 10, 500, 80)
    };
    return config;
  }

  function fallbackRuntime(config) {
    if (window.KeyBridgeMock) {
      return window.KeyBridgeMock.defaultRuntime(config);
    }
    return {
      serialStatus: 'disconnected',
      portName: null,
      error: null,
      lines: { cts: false, dsr: false, dcd: false, ri: false, rts: true },
      channels: config.channels.map(function (channel) {
        return {
          id: channel.id,
          readable: true,
          raw: false,
          stable: false,
          latched: false,
          lastTriggerAt: null,
          lastError: null
        };
      }),
      paused: false,
      elevated: false,
      configPath: '',
      version: '0.2.1',
      simulated: false
    };
  }

  function applyState(payload) {
    state.config = sanitizeConfig(payload.config);
    state.savedConfig = clone(state.config);
    state.runtime = payload.runtime && typeof payload.runtime === 'object'
      ? payload.runtime
      : fallbackRuntime(state.config);
    state.dirty = false;
  }

  function getChannel(id) {
    if (!state.config) return null;
    return state.config.channels.find(function (channel) {
      return channel.id === Number(id);
    }) || null;
  }

  function findRuntimeChannel(id) {
    if (!state.runtime || !Array.isArray(state.runtime.channels)) return null;
    return state.runtime.channels.find(function (channel) {
      return Number(channel.id) === Number(id);
    }) || null;
  }

  // 兼容后端两种返回：{ runtime } 或直接返回 RuntimeSnapshot
  function extractRuntime(response) {
    if (!response || typeof response !== 'object') return null;
    if (response.runtime && typeof response.runtime === 'object') return response.runtime;
    if (typeof response.serialStatus === 'string') return response;
    return null;
  }

  // 忽略暂停状态后比较两份配置，用于托盘切换时不弹“配置已更新”
  function configsEqualExceptPaused(left, right) {
    if (!left || !right) return false;
    const a = clone(left);
    const b = clone(right);
    if (a.app) a.app.paused = false;
    if (b.app) b.app.paused = false;
    return JSON.stringify(a) === JSON.stringify(b);
  }

  function effectiveLine(channel) {
    if (channel.readLine) return channel.readLine;
    return channel.source === 'rts' ? 'dsr' : 'cts';
  }

  function sourceLabel(channel) {
    const line = effectiveLine(channel);
    const auto = channel.source === 'rts' ? 'dsr' : 'cts';
    if (line !== auto) return (channel.source === 'rts' ? 'RTS' : 'CTS') + ' → ' + line.toUpperCase();
    return channel.source === 'rts' ? 'RTS → DSR' : 'CTS';
  }

  function isReadable(channel) {
    if (effectiveLine(channel) === 'rts') return false;
    const runtimeChannel = findRuntimeChannel(channel.id);
    return !(runtimeChannel && runtimeChannel.readable === false);
  }

  function keysCodes(keys) {
    return (keys || []).map(function (key) {
      return key.code;
    }).join('|');
  }

  function pausedNow() {
    if (state.runtime && typeof state.runtime.paused === 'boolean') return state.runtime.paused;
    return !!(state.config && state.config.app.paused);
  }

  // 当前进程是否管理员（缺字段时按普通权限处理）
  function isElevated() {
    return !!(state.runtime && state.runtime.elevated === true);
  }

  function markDirty() {
    if (!state.config || !state.savedConfig) return;
    state.dirty = JSON.stringify(state.config) !== JSON.stringify(state.savedConfig);
    updateSaveButton();
    scheduleAutoSave();
  }

  /**
   * 自动应用：改动后 ~700ms 自动保存并下发到 Rust 引擎，避免“改了没点保存、其实没生效”。
   * 有冲突（warn/error）时不自动保存，留给用户点“保存更改”确认。
   */
  function scheduleAutoSave(delay) {
    if (!state.config || state.saving) return;
    if (wizard.open || recorder.open || confirmState.open) return;
    if (!state.dirty) return;
    if (state.autoSaveTimer) window.clearTimeout(state.autoSaveTimer);
    state.autoSaveTimer = window.setTimeout(function () {
      state.autoSaveTimer = null;
      flushAutoSave();
    }, typeof delay === 'number' ? delay : 700);
  }

  function flushAutoSave() {
    if (!state.dirty || state.saving) return;
    if (wizard.open || recorder.open || confirmState.open) return;
    // 正在文本类输入框里打字时先不保存，避免重绘打断输入；失焦后再补。
    // 复选框/开关/滑杆没有输入中断风险，允许自动应用，保证勾选后立即生效。
    const active = document.activeElement;
    if (active && (active.tagName === 'TEXTAREA' || active.tagName === 'SELECT')) return;
    if (active && active.tagName === 'INPUT') {
      const type = String(active.type || 'text').toLowerCase();
      if (['text', 'number', 'search', 'email', 'url', 'tel', 'password'].indexOf(type) >= 0) return;
    }
    saveAll({ silent: true, auto: true });
  }

  /* ===== 启动 ===== */

  function boot() {
    initTheme();
    buildChannelCards();
    bindStaticEvents();
    state.api = resolveApi();
    state.apiMode = state.api.mode;
    init();
  }

  async function init() {
    const response = await call('get_state', {}, { silent: true });
    if (response && response.config) {
      applyState(response);
    } else {
      applyState({ config: clone(DEFAULT_CONFIG), runtime: fallbackRuntime(clone(DEFAULT_CONFIG)) });
      state.config.app.setupCompleted = true;
      state.savedConfig = clone(state.config);
      toast('读取应用状态失败，请重启 KeyBridge', 'error');
    }

    // QA 截图开关：仅 mock 预览下，?mock=1&ready=1 跳过首次引导
    const query = new URLSearchParams(window.location.search);
    if (state.apiMode === 'mock' && query.get('mock') === '1' && query.get('ready') === '1') {
      state.config.app.setupCompleted = true;
      state.savedConfig = clone(state.config);
      state.dirty = false;
    }

    await loadCatalog();
    state.savedConfig = clone(state.config);
    state.dirty = false;

    await loadLogs();
    await loadPorts(false);
    subscribeEvents();
    renderAll();

    if (!state.config.app.setupCompleted) {
      openWizard();
    } else {
      refreshReports();
    }
    window.setInterval(renderTriggerTimes, 1000);
  }

  async function loadCatalog() {
    const list = await call('get_key_catalog', {}, { silent: true });
    let source = null;
    if (Array.isArray(list) && list.length) {
      source = list;
    } else {
      source = window.KeyBridgeKeys.catalog;
      toast('按键目录读取失败，已使用内置目录', 'warn');
    }
    state.catalog = new Map(source.map(function (key) {
      return [key.code, key];
    }));
    rehydrateKeys();
  }

  function rehydrateKeys() {
    if (!state.config) return;
    state.config.channels.forEach(function (channel) {
      channel.keys = (channel.keys || []).map(function (key) {
        return state.catalog.get(key.code) || window.KeyBridgeKeys.get(key.code) || key;
      }).slice(0, 3);
    });
  }

  async function loadLogs() {
    const list = await call('get_logs', {});
    if (Array.isArray(list)) {
      state.logs = list;
    }
    renderLogs();
  }

  async function loadPorts(showToast) {
    if (state.busy.ports) return;
    state.busy.ports = true;
    renderSerial();
    const ports = await call('list_ports', {}, {});
    state.busy.ports = false;
    if (Array.isArray(ports)) {
      state.ports = ports;
    }
    renderSerial();
    if (showToast && Array.isArray(ports)) {
      toast(
        ports.length ? '已发现 ' + ports.length + ' 个串口' : '未检测到串口，请检查 CH340 是否已插入',
        ports.length ? 'success' : 'warn'
      );
    }
  }

  /* ===== 事件订阅与节流 ===== */

  function subscribeEvents() {
    const bindings = [
      ['runtime://changed', onRuntimeChanged],
      ['signal://changed', onSignalChanged],
      ['trigger://fired', onTriggerFired],
      ['config://changed', onConfigChanged],
      ['log://entry', onLogEntry],
      ['tray://action', onTrayAction]
    ];
    bindings.forEach(function (binding) {
      try {
        state.api.on(binding[0], binding[1]);
      } catch (err) {
        toast('订阅事件失败：' + normalizeError(err), 'error');
      }
    });
    state.subscribed = true;
  }

  // requestAnimationFrame 合并高频事件，避免重复重绘
  function schedule(parts) {
    parts.forEach(function (part) {
      pendingParts.add(part);
    });
    if (!rafHandle) {
      rafHandle = window.requestAnimationFrame(flushScheduled);
    }
  }

  function flushScheduled() {
    rafHandle = 0;
    const parts = Array.from(pendingParts);
    pendingParts.clear();
    parts.forEach(function (part) {
      try {
        renderPart(part);
      } catch (err) {
        const now = Date.now();
        if (now - ui.lastRenderErrorAt > 5000) {
          ui.lastRenderErrorAt = now;
          toast('界面刷新出错：' + normalizeError(err), 'error');
        }
      }
    });
  }

  function renderPart(part) {
    if (!state.config) return;
    if (part === 'header') renderHeader();
    else if (part === 'serial') renderSerial();
    else if (part === 'signal') renderSignalPanel();
    else if (part === 'channels') renderChannels();
    else if (part === 'prefs') renderPrefs();
    else if (part === 'logs') renderLogs();
    else if (part === 'footer') renderFooter();
  }

  function onRuntimeChanged(payload) {
    if (!payload || !payload.runtime || typeof payload.runtime !== 'object') return;
    const previous = state.runtime || {};
    state.runtime = payload.runtime;
    if (previous.serialStatus === 'connecting' && payload.runtime.serialStatus === 'online') {
      toast('已连接 ' + (payload.runtime.portName || '串口'), 'success');
    }
    if (previous.serialStatus === 'online' && payload.runtime.serialStatus === 'disconnected') {
      toast('串口已断开', 'info');
    }
    if (previous.serialStatus !== 'error' && payload.runtime.serialStatus === 'error' && payload.runtime.error) {
      toast('串口错误：' + payload.runtime.error, 'error');
    }
    schedule(['header', 'serial', 'signal', 'channels', 'prefs', 'footer']);
  }

  function onSignalChanged(payload) {
    if (!payload) return;
    const id = Number(payload.channelId);
    const runtimeChannel = findRuntimeChannel(id);
    if (runtimeChannel) {
      if (typeof payload.raw === 'boolean' || payload.raw === null) runtimeChannel.raw = payload.raw;
      if (typeof payload.stable === 'boolean' || payload.stable === null) runtimeChannel.stable = payload.stable;
      if (typeof payload.readable === 'boolean') runtimeChannel.readable = payload.readable;
    }
    schedule(['signal', 'channels']);
  }

  function onTriggerFired(payload) {
    if (!payload) return;
    const id = Number(payload.channelId);
    const runtimeChannel = findRuntimeChannel(id);
    if (runtimeChannel) {
      runtimeChannel.lastTriggerAt = Number(payload.at) || Date.now();
      if (payload.action === 'latched') runtimeChannel.latched = true;
      if (payload.action === 'unlatched' || payload.action === 'released') runtimeChannel.latched = false;
    }
    flashChannel(id);
    renderTriggerTimes();
  }

  function onConfigChanged(payload) {
    if (!payload || !payload.config) return;
    if (wizard.open) return; // 引导编辑期间忽略外部配置，避免覆盖草稿
    if (state.saving) return; // 保存过程中由 save_config 的返回值处理，避免重复提示
    const previous = state.config;
    const next = sanitizeConfig(payload.config);
    const same = !!previous && JSON.stringify(previous) === JSON.stringify(next);
    const pausedOnly = !!previous && !same && configsEqualExceptPaused(previous, next);
    const channelsChanged = !previous || JSON.stringify(previous.channels) !== JSON.stringify(next.channels);
    state.config = next;
    state.savedConfig = clone(next);
    state.dirty = false;
    rehydrateKeys();
    renderAll();
    if (channelsChanged) refreshReports();
    if (!same && !pausedOnly) toast('配置已更新', 'info');
  }

  function onLogEntry(payload) {
    if (!payload || !payload.entry) return;
    state.logs.push(payload.entry);
    trimLogs();
    if (wizard.open) return;
    schedule(['logs']);
  }

  function onTrayAction(payload) {
    const action = payload && payload.action;
    if (action === 'pause' || action === 'resume') {
      syncPausedFromBackend();
    }
  }

  async function syncPausedFromBackend() {
    const response = await call('get_state', {});
    if (!response || !response.runtime) return;
    state.runtime = response.runtime;
    const paused = !!response.runtime.paused;
    if (state.config) state.config.app.paused = paused;
    if (state.savedConfig) state.savedConfig.app.paused = paused;
    schedule(['header', 'channels', 'prefs', 'footer']);
  }

  /* ===== 渲染 ===== */

  function renderAll() {
    if (!state.config) return;
    renderHeader();
    renderSerial();
    renderSignalPanel();
    renderPrefs();
    renderChannels();
    renderLogs();
    renderFooter();
    updateSaveButton();
    renderTriggerTimes();
  }

  function renderHeader() {
    if (!state.config) return;
    const runtime = state.runtime || {};
    const status = runtime.serialStatus || 'disconnected';
    const version = document.getElementById('version');
    if (version) version.textContent = 'v' + (runtime.version || '0.2.1');

    const pill = document.getElementById('conn-pill');
    const pillText = document.getElementById('conn-pill-text');
    if (pill && pillText) {
      const mapping = {
        online: ['pill-online', '已连接'],
        connecting: ['pill-connecting', '连接中'],
        error: ['pill-error', '串口错误'],
        disconnected: ['pill-idle', '未连接']
      };
      const item = mapping[status] || mapping.disconnected;
      pill.className = 'pill ' + item[0];
      let text = item[1];
      if (status === 'online' && runtime.portName) text = '已连接 ' + runtime.portName;
      if (status === 'connecting' && runtime.portName) text = '连接中 ' + runtime.portName;
      pillText.textContent = text;
    }

    const paused = pausedNow();
    const pauseToggle = document.getElementById('pause-toggle');
    if (pauseToggle && document.activeElement !== pauseToggle) {
      pauseToggle.checked = paused;
    }
    const pauseChip = document.getElementById('pause-chip');
    if (pauseChip) pauseChip.classList.toggle('is-on', paused);

    updateSaveButton();
  }

  function updateSaveButton() {
    const button = document.getElementById('save-btn');
    if (!button) return;
    const dirty = !!state.dirty;
    button.disabled = !dirty || state.saving;
    button.textContent = state.saving ? '应用中…' : (dirty ? '应用更改' : '已自动应用');
    button.title = dirty
      ? '改动约 0.7 秒后自动应用；也可以点这里立即应用（Ctrl+S）'
      : '所有改动已自动保存并生效';
  }

  function renderSerial() {
    if (!state.config) return;
    const serial = state.config.serial;
    const runtime = state.runtime || {};
    const status = runtime.serialStatus || 'disconnected';
    const connecting = status === 'connecting';
    const online = status === 'online';
    const current = serial.portName || '';

    const badge = document.getElementById('serial-badge');
    if (badge) {
      const map = {
        online: ['badge-success', '已连接'],
        connecting: ['badge-warn', '连接中'],
        error: ['badge-danger', '错误'],
        disconnected: ['badge-ghost', '未连接']
      };
      const item = map[status] || map.disconnected;
      badge.className = 'badge ' + item[0];
      badge.textContent = item[1];
    }

    const select = document.getElementById('port-select');
    if (select) {
      const signature = current + '|' + state.ports.map(function (port) {
        return port.name + '/' + (port.friendlyName || '');
      }).join(',');
      if (signature !== ui.portSignature) {
        select.textContent = '';
        const autoOption = document.createElement('option');
        autoOption.value = '';
        autoOption.textContent = '自动选择 CH340';
        select.appendChild(autoOption);
        state.ports.forEach(function (port) {
          const option = document.createElement('option');
          option.value = port.name;
          const friendly = port.friendlyName || '';
          let label = port.name;
          if (friendly && friendly.indexOf(port.name) >= 0) label = friendly;
          else if (friendly) label = port.name + ' · ' + friendly;
          if (port.isCh340 && label.indexOf('CH340') < 0) label += ' · CH340';
          option.textContent = label;
          select.appendChild(option);
        });
        if (current && !state.ports.some(function (port) { return port.name === current; })) {
          const stale = document.createElement('option');
          stale.value = current;
          stale.textContent = current + '（未检测到）';
          select.appendChild(stale);
        }
        ui.portSignature = signature;
      }
      select.value = current;
      select.disabled = online || connecting;
    }

    const ch340 = document.getElementById('ch340-badge');
    if (ch340) {
      const selected = state.ports.find(function (port) { return port.name === current; });
      const autoCh340 = !current && state.ports.some(function (port) { return port.isCh340; });
      const show = (selected && selected.isCh340) || autoCh340;
      ch340.classList.toggle('hidden', !show);
      ch340.title = current ? '当前端口为 CH340 系列' : '已检测到 CH340，自动选择会优先使用';
    }

    const hint = document.getElementById('port-hint');
    if (hint) {
      if (state.busy.ports) hint.textContent = '正在枚举串口…';
      else if (!state.ports.length) hint.textContent = '未检测到串口，请插入 CH340 后点击刷新';
      else if (online) hint.textContent = '已连接 ' + (runtime.portName || current) + '，正在实时采样。';
      else if (connecting) hint.textContent = '正在打开 ' + (runtime.portName || current) + '…';
      else if (status === 'error') hint.textContent = '串口打开失败，请检查端口占用或更换端口。';
      else hint.textContent = '共发现 ' + state.ports.length + ' 个串口，CH340 会显示徽标。';
    }

    const refresh = document.getElementById('refresh-ports');
    if (refresh) {
      refresh.disabled = state.busy.ports;
      refresh.textContent = state.busy.ports ? '刷新中' : '刷新';
    }

    const connect = document.getElementById('connect-btn');
    if (connect) {
      connect.disabled = state.busy.connect || connecting;
      connect.textContent = connecting ? '连接中…' : (online ? '断开连接' : '连接串口');
      connect.className = 'btn btn-block ' + (online ? 'btn-danger-ghost' : 'btn-primary');
    }

    const errorLine = document.getElementById('serial-error');
    if (errorLine) {
      const message = runtime.error || '';
      errorLine.classList.toggle('hidden', !message);
      errorLine.textContent = message;
    }

    const autoConnect = document.getElementById('auto-connect');
    if (autoConnect) autoConnect.checked = !!serial.autoConnect;

    const poll = document.getElementById('poll-interval');
    if (poll && document.activeElement !== poll) poll.value = serial.pollIntervalMs;
    const baud = document.getElementById('baud-rate');
    if (baud && document.activeElement !== baud) baud.value = serial.baudRate;
  }

  function renderSignalPanel() {
    if (!state.config) return;
    const serial = state.config.serial;
    const runtime = state.runtime || {};
    const lines = runtime.lines || {};
    const status = runtime.serialStatus || 'disconnected';

    const invert = document.getElementById('invert-toggle');
    if (invert) invert.checked = !!serial.invert;

    const range = document.getElementById('debounce-range');
    const number = document.getElementById('debounce-number');
    if (range) {
      if (document.activeElement !== range) range.value = serial.debounceMs;
      range.style.setProperty('--fill', fillPercent(serial.debounceMs));
    }
    if (number && document.activeElement !== number) number.value = serial.debounceMs;

    ['cts', 'dsr', 'dcd', 'ri'].forEach(function (line) {
      const item = document.querySelector('.line-item[data-line="' + line + '"]');
      if (!item) return;
      const on = !!lines[line];
      item.classList.toggle('on', on);
      const stateEl = item.querySelector('.line-state');
      if (stateEl) stateEl.textContent = on ? '有信号' : '无信号';
    });

    const rts = document.getElementById('rts-state');
    if (rts) {
      const level = lines.rts;
      rts.textContent = level === true ? '高电平' : level === false ? '低电平' : '未知';
      rts.className = 'pill ' + (level === true ? 'pill-cyan' : 'pill-ghost');
    }

    const summary = document.getElementById('lines-summary');
    if (summary) {
      const map = {
        online: ['badge-success', '实时采样中'],
        connecting: ['badge-warn', '连接中'],
        error: ['badge-danger', '采样异常'],
        disconnected: ['badge-ghost', '等待连接']
      };
      const item = map[status] || map.disconnected;
      summary.className = 'badge ' + item[0];
      summary.textContent = item[1];
    }

    const lineMap = document.getElementById('line-map');
    if (lineMap) {
      const first = getChannel(1);
      lineMap.textContent = '读取 ' + (first ? effectiveLine(first).toUpperCase() : 'CTS');
    }
  }

  function renderPrefs() {
    if (!state.config) return;
    const app = state.config.app;
    const map = [
      ['close-to-tray', 'closeToTray'],
      ['notification', 'notification'],
      ['sound', 'sound'],
      ['start-minimized', 'startMinimized'],
      ['autostart', 'autostart']
    ];
    map.forEach(function (pair) {
      const input = document.getElementById(pair[0]);
      if (input) input.checked = !!app[pair[1]];
    });
    $$('#send-mode .seg-btn').forEach(function (button) {
      button.classList.toggle('active', button.getAttribute('data-send') === app.sendMode);
    });
    const adminRow = document.getElementById('admin-row');
    if (adminRow) adminRow.classList.toggle('hidden', isElevated());
  }

  function channelCardHtml(id) {
    return '' +
      '<article class="card channel-card" data-channel="' + id + '">' +
        '<header class="channel-head">' +
          '<span class="source-chip" data-role="source">CTS</span>' +
          '<span class="badge conflict-badge" data-role="conflict">未设置</span>' +
          '<label class="switch-chip" title="启用快捷键触发">' +
            '<span class="switch switch-sm"><input type="checkbox" data-role="enabled"><span class="switch-track"></span></span>' +
            '<span>启用</span>' +
          '</label>' +
        '</header>' +
        '<div class="channel-rows">' +
          '<div class="channel-row">' +
            '<span class="row-label">快捷键</span>' +
            '<div class="keychips" data-role="keys"></div>' +
            '<span class="muted small" data-role="keys-empty">未设置</span>' +
            '<div class="row-actions-right">' +
              '<button type="button" class="btn btn-ghost btn-xs" data-role="record">录制</button>' +
              '<button type="button" class="btn btn-ghost btn-xs" data-role="clear">清除</button>' +
            '</div>' +
          '</div>' +
          '<div class="channel-row">' +
            '<span class="row-label">模式</span>' +
            '<div class="segmented" data-role="mode">' +
              '<button type="button" class="seg-btn" data-mode="momentary">点动</button>' +
              '<button type="button" class="seg-btn" data-mode="toggle">点开点关</button>' +
            '</div>' +
            '<span class="hint" data-role="mode-hint">点动：按住触发，松开释放</span>' +
          '</div>' +
          '<div class="signal-strip">' +
            '<span class="signal-pair">raw <b data-role="raw">—</b><span class="arrow">→</span>stable <b data-role="stable">—</b></span>' +
            '<span class="latch hidden" data-role="latched">未锁存</span>' +
            '<span class="last-trigger">最近触发 <b data-role="last">—</b></span>' +
            '<span class="readline-hint" data-role="readline-hint"></span>' +
          '</div>' +
          '<p class="channel-warning hidden" data-role="warning"><span class="warn-icon" aria-hidden="true">!</span><span data-role="warning-text"></span></p>' +
          '<div class="channel-debug">' +
            '<span class="row-label">调试</span>' +
            '<button type="button" class="btn btn-ghost btn-xs" data-role="press">模拟按下</button>' +
            '<button type="button" class="btn btn-ghost btn-xs" data-role="release">模拟松开</button>' +
            '<details class="advanced inline-advanced">' +
              '<summary>高级</summary>' +
              '<div class="advanced-body">' +
                '<label class="inline-field">读取线' +
                  '<select class="select select-sm" data-role="readline">' +
                    '<option value="">自动</option>' +
                    '<option value="cts">CTS</option>' +
                    '<option value="dsr">DSR</option>' +
                    '<option value="dcd">DCD</option>' +
                    '<option value="ri">RI</option>' +
                  '</select>' +
                '</label>' +
              '</div>' +
            '</details>' +
          '</div>' +
        '</div>' +
      '</article>';
  }

  function buildChannelCards() {
    const host = document.getElementById('channel-list');
    if (!host) return;
    host.textContent = '';
    ui.cards = {};
    [1].forEach(function (id) {
      const wrapper = document.createElement('div');
      wrapper.innerHTML = channelCardHtml(id);
      const card = wrapper.firstElementChild;
      host.appendChild(card);
      const q = function (selector) {
        return card.querySelector(selector);
      };
      ui.cards[id] = {
        card: card,
        source: q('[data-role="source"]'),
        conflict: q('[data-role="conflict"]'),
        enabled: q('[data-role="enabled"]'),
        keys: q('[data-role="keys"]'),
        keysEmpty: q('[data-role="keys-empty"]'),
        record: q('[data-role="record"]'),
        clear: q('[data-role="clear"]'),
        modeBtns: $$('[data-role="mode"] .seg-btn', card),
        modeHint: q('[data-role="mode-hint"]'),
        raw: q('[data-role="raw"]'),
        stable: q('[data-role="stable"]'),
        latched: q('[data-role="latched"]'),
        last: q('[data-role="last"]'),
        readHint: q('[data-role="readline-hint"]'),
        warning: q('[data-role="warning"]'),
        warningText: q('[data-role="warning-text"]'),
        press: q('[data-role="press"]'),
        release: q('[data-role="release"]'),
        readline: q('[data-role="readline"]')
      };
    });
  }

  function renderKeychips(host, keys) {
    if (!host) return;
    host.textContent = '';
    (keys || []).forEach(function (key, index) {
      if (index > 0) {
        const plus = document.createElement('span');
        plus.className = 'key-plus';
        plus.textContent = '+';
        host.appendChild(plus);
      }
      const chip = document.createElement('span');
      chip.className = 'keycap' + (key.modifier ? ' mod' : '');
      chip.textContent = key.label || key.code;
      chip.title = key.code + ' · VK ' + key.vk + ' · Scan ' + key.scan + (key.extended ? ' · 扩展键' : '');
      host.appendChild(chip);
    });
  }

  function setSignalValue(element, value) {
    if (!element) return;
    if (typeof value !== 'boolean') {
      element.textContent = '—';
      element.className = '';
      return;
    }
    // raw / stable 显示软件判定出的按下状态，避免“高/低”与硬件接法混淆
    element.textContent = value ? '按下' : '松开';
    element.className = value ? 'is-high' : 'is-low';
  }

  function ensureReadlineOption(select, value) {
    if (!select || value !== 'rts') return;
    if (select.querySelector('option[value="rts"]')) return;
    const option = document.createElement('option');
    option.value = 'rts';
    option.textContent = 'RTS（不可读）';
    select.appendChild(option);
  }

  function renderChannels() {
    if (!state.config) return;
    state.config.channels.forEach(function (channel) {
      const refs = ui.cards[channel.id];
      if (!refs) return;
      const readable = isReadable(channel);
      const runtimeChannel = findRuntimeChannel(channel.id);
      const report = state.reports[channel.id];
      const keys = channel.keys || [];

      refs.source.textContent = sourceLabel(channel);
      refs.source.title = '来源 ' + channel.source.toUpperCase() + '，实际读取 ' + effectiveLine(channel).toUpperCase();
      refs.card.classList.toggle('unreadable', !readable);

      refs.enabled.checked = !!channel.enabled;
      refs.enabled.disabled = !readable;

      refs.conflict.className = 'badge conflict-badge ' + (keys.length && report ? badgeClass(report.level) : 'badge-ghost');
      refs.conflict.textContent = !keys.length ? '未设置' : (report ? (CONFLICT_TEXT[report.level] || '未知') : '未检测');
      refs.conflict.title = report ? report.message : (keys.length ? '保存时会自动检测冲突' : '尚未录制快捷键');

      renderKeychips(refs.keys, keys);
      refs.keysEmpty.classList.toggle('hidden', keys.length > 0);

      refs.modeBtns.forEach(function (button) {
        button.classList.toggle('active', button.getAttribute('data-mode') === channel.mode);
      });
      refs.modeHint.textContent = channel.mode === 'toggle'
        ? '点开点关：按一次按下，再按一次释放'
        : '点动：按住触发，松开释放';

      setSignalValue(refs.raw, runtimeChannel ? runtimeChannel.raw : null);
      setSignalValue(refs.stable, runtimeChannel ? runtimeChannel.stable : null);

      const latched = !!(runtimeChannel && runtimeChannel.latched);
      refs.latched.classList.toggle('hidden', channel.mode !== 'toggle');
      refs.latched.classList.toggle('on', latched);
      refs.latched.textContent = latched ? '已锁存' : '未锁存';

      refs.last.textContent = relativeTime(runtimeChannel ? runtimeChannel.lastTriggerAt : null);
      refs.readHint.textContent = '读取 ' + effectiveLine(channel).toUpperCase() + (channel.readLine ? '（手动）' : '');

      refs.warning.classList.toggle('hidden', readable);
      if (!readable) {
        refs.warningText.textContent = (runtimeChannel && runtimeChannel.lastError) ||
          'RTS 是输出线，Windows 无法读取；请改用 CTS/DSR';
      }

      refs.press.disabled = !readable;
      refs.release.disabled = !readable;

      ensureReadlineOption(refs.readline, channel.readLine);
      if (document.activeElement !== refs.readline) refs.readline.value = channel.readLine || '';
    });
  }

  function renderTriggerTimes() {
    if (!state.config) return;
    state.config.channels.forEach(function (channel) {
      const refs = ui.cards[channel.id];
      if (!refs) return;
      const runtimeChannel = findRuntimeChannel(channel.id);
      refs.last.textContent = relativeTime(runtimeChannel ? runtimeChannel.lastTriggerAt : null);
    });
  }

  function renderLogs() {
    const host = document.getElementById('log-list');
    if (!host) return;
    const nearBottom = host.scrollHeight - host.scrollTop - host.clientHeight < 32;
    host.textContent = '';
    if (!state.logs.length) {
      const empty = document.createElement('div');
      empty.className = 'log-empty';
      empty.textContent = '暂无日志';
      host.appendChild(empty);
    } else {
      state.logs.forEach(function (entry) {
        host.appendChild(logRow(entry));
      });
    }
    const count = document.getElementById('log-count');
    if (count) count.textContent = state.logs.length + ' 条';
    if (nearBottom) host.scrollTop = host.scrollHeight;
  }

  function logRow(entry) {
    const row = document.createElement('div');
    row.className = 'log-row ' + (entry.level || 'info');
    const time = document.createElement('span');
    time.className = 'log-time';
    time.textContent = formatTime(entry.at);
    const level = document.createElement('span');
    level.className = 'log-level';
    level.textContent = LEVEL_TEXT[entry.level] || '信息';
    const message = document.createElement('span');
    message.className = 'log-msg';
    message.textContent = entry.text || '';
    row.appendChild(time);
    row.appendChild(level);
    row.appendChild(message);
    return row;
  }

  function trimLogs() {
    const limit = clampInt(state.config ? state.config.app.logLimit : 80, 10, 500, 80);
    while (state.logs.length > limit) state.logs.shift();
  }

  function renderFooter() {
    if (!state.config) return;
    const runtime = state.runtime || {};
    const path = runtime.configPath || '';
    const pathEl = document.getElementById('config-path');
    if (pathEl) {
      pathEl.textContent = '配置文件：' + (path || '—');
      pathEl.title = path;
    }
    const sendEl = document.getElementById('send-mode-status');
    if (sendEl) {
      sendEl.textContent = '发送方式：' + (state.config.app.sendMode === 'scan' ? '扫描码' : '虚拟键');
    }
    const elevationEl = document.getElementById('elevation-badge');
    if (elevationEl) {
      const elevated = isElevated();
      elevationEl.textContent = elevated ? '管理员' : '普通权限';
      elevationEl.className = 'badge status-badge ' + (elevated ? 'badge-success' : 'badge-ghost');
      elevationEl.title = '目标程序以管理员运行时需要以管理员运行 KeyBridge';
    }
    const modeEl = document.getElementById('app-mode');
    if (modeEl) {
      if (state.apiMode === 'mock') {
        modeEl.textContent = '浏览器预览 · 模拟数据';
        modeEl.className = 'status-item status-mock';
      } else {
        modeEl.textContent = runtime.simulated ? '桌面运行 · 含模拟信号' : '桌面运行';
        modeEl.className = 'status-item';
      }
    }
  }

  function flashChannel(id) {
    const refs = ui.cards[id];
    if (!refs) return;
    refs.card.classList.remove('flash');
    refs.card.getBoundingClientRect();
    refs.card.classList.add('flash');
    window.setTimeout(function () {
      refs.card.classList.remove('flash');
    }, 800);
  }

  /* ===== 通道操作 ===== */

  function channelIdFromEvent(event) {
    const card = event.target && event.target.closest ? event.target.closest('.channel-card') : null;
    return card ? Number(card.getAttribute('data-channel')) : 0;
  }

  function onChannelClick(event) {
    const id = channelIdFromEvent(event);
    if (!id) return;
    const modeButton = event.target.closest('.seg-btn[data-mode]');
    if (modeButton) {
      const channel = getChannel(id);
      if (!channel) return;
      channel.mode = modeButton.getAttribute('data-mode') === 'toggle' ? 'toggle' : 'momentary';
      markDirty();
      renderChannels();
      return;
    }
    const target = event.target.closest('[data-role]');
    if (!target) return;
    const role = target.getAttribute('data-role');
    if (role === 'record') openRecorder(id);
    else if (role === 'clear') clearChannelKeys(id);
    else if (role === 'press') simulateChannel(id, 'press');
    else if (role === 'release') simulateChannel(id, 'release');
  }

  function onChannelChange(event) {
    const id = channelIdFromEvent(event);
    if (!id) return;
    const channel = getChannel(id);
    if (!channel) return;

    const enabled = event.target.closest('[data-role="enabled"]');
    if (enabled) {
      channel.enabled = !!enabled.checked;
      markDirty();
      return;
    }
    const readline = event.target.closest('[data-role="readline"]');
    if (readline) {
      channel.readLine = readline.value || null;
      markDirty();
      renderChannels();
      renderSignalPanel();
      return;
    }
  }

  function clearChannelKeys(id) {
    const channel = getChannel(id);
    if (!channel) return;
    channel.keys = [];
    state.reports[id] = null;
    markDirty();
    renderChannels();
    toast('已清除快捷键', 'info');
  }

  async function simulateChannel(id, kind) {
    const target = ui.cards[id];
    const button = target ? (kind === 'press' ? target.press : target.release) : null;
    if (button) button.disabled = true;
    const command = kind === 'press' ? 'simulate_press' : 'simulate_release';
    const response = await call(command, { channelId: id }, {});
    const runtimeSnapshot = extractRuntime(response);
    if (runtimeSnapshot) {
      state.runtime = runtimeSnapshot;
      schedule(['header', 'serial', 'signal', 'channels']);
    }
    if (button) button.disabled = false;
  }

  /* ===== 串口与设置操作 ===== */

  function onPortChange(value) {
    if (!state.config) return;
    state.config.serial.portName = value || null;
    markDirty();
    renderSerial();
  }

  async function toggleConnection() {
    if (!state.config || state.busy.connect) return;
    const status = state.runtime ? state.runtime.serialStatus : 'disconnected';
    state.busy.connect = true;
    renderSerial();
    try {
      if (status === 'online' || status === 'connecting') {
        const response = await call('disconnect', {}, {});
        const runtimeSnapshot = extractRuntime(response);
        if (runtimeSnapshot) {
          const wasDisconnected = !!(state.runtime && state.runtime.serialStatus === 'disconnected');
          state.runtime = runtimeSnapshot;
          if (runtimeSnapshot.serialStatus === 'disconnected') {
            if (!wasDisconnected) toast('串口已断开', 'info');
          } else {
            toast('正在断开串口…', 'info');
          }
        }
      } else {
        const args = { port: state.config.serial.portName || null };
        const response = await call('connect', args, {});
        const runtimeSnapshot = extractRuntime(response);
        if (runtimeSnapshot) {
          state.runtime = runtimeSnapshot;
          if (!state.config.serial.portName && runtimeSnapshot.portName) {
            state.config.serial.portName = runtimeSnapshot.portName;
            markDirty();
          }
          if (runtimeSnapshot.serialStatus === 'connecting') {
            toast('正在连接 ' + (runtimeSnapshot.portName || '串口') + '…', 'info');
          }
        }
      }
    } finally {
      state.busy.connect = false;
      renderAll();
    }
  }

  async function setPaused(paused) {
    if (state.busy.pause) return;
    state.busy.pause = true;
    const response = await call('set_paused', { paused: !!paused }, {});
    state.busy.pause = false;
    const runtimeSnapshot = extractRuntime(response);
    if (runtimeSnapshot) {
      state.runtime = runtimeSnapshot;
      state.config.app.paused = !!paused;
      state.savedConfig.app.paused = !!paused;
      state.dirty = JSON.stringify(state.config) !== JSON.stringify(state.savedConfig);
    }
    renderHeader();
    renderChannels();
    updateSaveButton();
  }

  function onDebounceChange(value, sourceElement) {
    if (!state.config || value === '') return;
    const next = clampInt(value, 1, 300, state.config.serial.debounceMs);
    state.config.serial.debounceMs = next;
    const range = document.getElementById('debounce-range');
    const number = document.getElementById('debounce-number');
    if (range) {
      range.value = next;
      range.style.setProperty('--fill', fillPercent(next));
    }
    if (number && sourceElement !== number) number.value = next;
    markDirty();
  }

  function onPollIntervalChange(value) {
    if (!state.config) return;
    const next = clampInt(value, 1, 20, state.config.serial.pollIntervalMs);
    state.config.serial.pollIntervalMs = next;
    const input = document.getElementById('poll-interval');
    if (input) input.value = next;
    markDirty();
  }

  function onBaudRateChange(value) {
    if (!state.config) return;
    const next = clampInt(value, 300, 921600, state.config.serial.baudRate);
    state.config.serial.baudRate = next;
    const input = document.getElementById('baud-rate');
    if (input) input.value = next;
    markDirty();
  }

  async function hideToTray() {
    // 隐藏前先把未应用的改动落盘，避免“改了没生效就藏起来”
    if (state.dirty && !state.saving) {
      await saveAll({ silent: true, auto: true });
    }
    const response = await call('hide_window', {}, {});
    if (response && state.apiMode === 'mock') {
      toast('已请求隐藏到托盘（浏览器预览不会隐藏窗口）', 'info');
    }
  }

  async function restartAsAdmin() {
    if (restartPending) return;
    const ok = await openConfirm({
      title: '以管理员身份重启',
      message: '将以管理员权限重启 KeyBridge。系统会弹出 UAC 提示，当前快捷键会短暂中断。',
      confirmText: '重启',
      cancelText: '取消'
    });
    if (!ok) return;
    const button = document.getElementById('restart-admin-btn');
    restartPending = true;
    if (button) button.disabled = true;
    const response = await call('restart_as_admin', {}, {});
    restartPending = false;
    if (button) button.disabled = false;
    if (response && state.apiMode === 'mock') {
      toast('浏览器预览无法重启为管理员，请在 Windows 实机验证', 'info');
    }
  }

  async function quitApp() {
    const ok = await openConfirm({
      title: '退出 KeyBridge',
      message: '退出前会释放所有按下的按键；如果只是关闭窗口，程序会继续在托盘运行。',
      confirmText: '退出程序',
      cancelText: '取消',
      tone: 'danger'
    });
    if (!ok) return;
    if (state.dirty && !state.saving) {
      await saveAll({ silent: true, auto: true });
    }
    if (state.apiMode === 'mock') {
      const response = await call('quit_app', {}, {});
      if (response) toast('已请求退出程序（浏览器预览不会退出）', 'info');
      return;
    }
    // 后端命令名为 quit_app_cmd；兼容文档中的 quit_app，避免契约变动后失效
    try {
      await state.api.invoke('quit_app_cmd', {});
    } catch (firstError) {
      try {
        await state.api.invoke('quit_app', {});
      } catch (fallbackError) {
        toast('退出程序失败：' + normalizeError(fallbackError || firstError), 'error');
      }
    }
  }

  async function clearLogs() {
    const response = await call('clear_logs', {}, {});
    if (!response) return;
    state.logs = [];
    renderLogs();
    toast('日志已清空', 'info');
  }

  /* ===== 冲突检测与保存 ===== */

  async function probeAllChannels() {
    const result = {};
    let failed = false;
    const channels = state.config.channels.slice();
    for (let i = 0; i < channels.length; i += 1) {
      const channel = channels[i];
      if (!channel.keys.length) {
        result[channel.id] = null;
        state.reports[channel.id] = null;
        continue;
      }
      const report = await call('probe_hotkey', { keys: clone(channel.keys), channelId: channel.id }, {});
      if (!report) failed = true;
      result[channel.id] = report || null;
      state.reports[channel.id] = result[channel.id];
    }
    if (failed) toast('部分快捷键冲突检测失败，仍可继续保存', 'warn');
    renderChannels();
    return result;
  }

  async function refreshReport(channelId) {
    const channel = getChannel(channelId);
    if (!channel) return;
    if (!channel.keys.length) {
      state.reports[channelId] = null;
      renderChannels();
      return;
    }
    const codes = keysCodes(channel.keys);
    const report = await call('probe_hotkey', { keys: clone(channel.keys), channelId: channelId });
    const current = getChannel(channelId);
    if (!current || keysCodes(current.keys) !== codes) return;
    if (report) state.reports[channelId] = report;
    renderChannels();
    if (wizard.open) renderWizard();
  }

  async function refreshReports() {
    await Promise.all(state.config.channels.map(function (channel) {
      return refreshReport(channel.id);
    }));
  }

  async function openConflictConfirm(items) {
    const body = document.createElement('div');
    body.className = 'conflict-list';
    items.forEach(function (item) {
      const row = document.createElement('div');
      row.className = 'conflict-item ' + levelClass(item.report.level);
      const head = document.createElement('div');
      head.className = 'conflict-item-head';
      const name = document.createElement('span');
      name.className = 'conflict-item-name';
      name.textContent = '当前绑定';
      const chip = document.createElement('span');
      chip.className = 'badge ' + badgeClass(item.report.level);
      chip.textContent = CONFLICT_TEXT[item.report.level] || '提示';
      head.appendChild(name);
      head.appendChild(chip);
      const keys = document.createElement('div');
      keys.className = 'conflict-item-keys';
      keys.textContent = window.KeyBridgeKeys.labelOf(item.channel.keys);
      const message = document.createElement('p');
      message.className = 'conflict-item-msg';
      message.textContent = item.report.message;
      row.appendChild(head);
      row.appendChild(keys);
      row.appendChild(message);
      body.appendChild(row);
    });
    return openConfirm({
      title: '快捷键存在冲突',
      lead: '以下快捷键可能无法正常触发。仍然保存后可以继续使用，也可以返回修改。',
      body: body,
      confirmText: '仍然保存',
      cancelText: '返回修改',
      tone: items.some(function (item) { return item.report.level === 'error'; }) ? 'danger' : 'warn'
    });
  }

  async function saveAll(options) {
    const opts = options || {};
    const silent = !!opts.silent;
    const auto = !!opts.auto;
    if (!state.config || state.saving) return false;

    const reports = await probeAllChannels();
    const blocking = [];
    state.config.channels.forEach(function (channel) {
      const report = reports[channel.id];
      if (report && (report.level === 'warn' || report.level === 'error')) {
        blocking.push({ channel: channel, report: report });
      }
    });
    if (blocking.length) {
      if (auto) {
        // 自动应用遇到冲突就停下，等用户手动确认
        if (!state.autoBlocked) {
          state.autoBlocked = true;
          toast('快捷键与系统/其它程序冲突，请点右上角“保存更改”确认', 'warn');
        }
        state.dirty = true;
        updateSaveButton();
        return false;
      }
      const proceed = await openConflictConfirm(blocking);
      if (!proceed) return false;
    }

    state.saving = true;
    updateSaveButton();
    const response = await call('save_config', { config: clone(state.config) }, {});
    state.saving = false;
    if (!response || !response.config) {
      updateSaveButton();
      return false;
    }
    state.config = sanitizeConfig(response.config);
    state.savedConfig = clone(state.config);
    if (response.runtime) state.runtime = response.runtime;
    state.dirty = false;
    state.autoBlocked = false;
    renderAll();
    if (!silent) {
      toast(opts.successText || '配置已保存', 'success');
    }
    return true;
  }

  /* ===== 快捷键录制 ===== */

  function openRecorder(channelId) {
    const channel = getChannel(channelId);
    if (!channel) return;
    recorder.open = true;
    recorder.channelId = channelId;
    recorder.keys = clone(channel.keys || []);
    recorder.report = state.reports[channelId] || null;
    recorder.seq = 0;
    recorder.notice = '';
    recorder.returnFocus = document.activeElement;
    const overlay = document.getElementById('recorder');
    if (overlay) overlay.classList.remove('hidden');
    renderRecorder();
    const modal = document.querySelector('.recorder-modal');
    if (modal && typeof modal.focus === 'function') modal.focus();
    if (recorder.keys.length) probeRecorder();
  }

  function closeRecorder(restoreFocus) {
    const target = recorder.returnFocus;
    recorder.open = false;
    recorder.keys = [];
    recorder.report = null;
    recorder.notice = '';
    recorder.returnFocus = null;
    recorder.seq += 1;
    const overlay = document.getElementById('recorder');
    if (overlay) overlay.classList.add('hidden');
    if (restoreFocus !== false && target && typeof target.focus === 'function') {
      try {
        target.focus();
      } catch (err) {
        // 原元素可能已被重绘移除，忽略即可
      }
    }
  }

  function renderRecorder() {
    if (!recorder.open) return;
    const keysHost = document.getElementById('recorder-keys');
    if (keysHost) {
      keysHost.textContent = '';
      if (!recorder.keys.length) {
        const empty = document.createElement('span');
        empty.className = 'recorder-empty';
        empty.textContent = '等待按键…';
        keysHost.appendChild(empty);
      } else {
        renderKeychips(keysHost, recorder.keys);
      }
    }

    const reportHost = document.getElementById('recorder-report');
    if (reportHost) {
      if (recorder.report) {
        reportHost.className = 'conflict-box ' + levelClass(recorder.report.level);
        reportHost.textContent = reportText(recorder.report);
      } else {
        reportHost.className = 'conflict-box hidden';
        reportHost.textContent = '';
      }
    }

    const message = document.getElementById('recorder-message');
    if (message) {
      const text = recorder.notice || (recorder.keys.length
        ? '可继续按键，完成后点确认；Esc 取消，Backspace 删除最后一个键。'
        : '按下 1–3 个键；Esc 取消，Backspace 删除最后一个键。');
      message.textContent = text;
      message.className = 'hint' + (recorder.notice ? ' notice-warn' : '');
    }

    const confirm = document.getElementById('recorder-confirm');
    if (confirm) confirm.disabled = !recorder.keys.length;
    const clear = document.getElementById('recorder-clear');
    if (clear) clear.disabled = !recorder.keys.length;
  }

  function recorderChanged() {
    recorder.notice = '';
    recorder.report = null;
    renderRecorder();
    if (recorder.keys.length) probeRecorder();
  }

  async function probeRecorder() {
    if (!recorder.open || !recorder.keys.length) return;
    recorder.seq += 1;
    const seq = recorder.seq;
    const keys = clone(recorder.keys);
    const report = await call('probe_hotkey', { keys: keys, channelId: recorder.channelId }, {});
    if (!recorder.open || seq !== recorder.seq) return;
    recorder.report = report || null;
    if (!report) recorder.notice = '冲突检测暂不可用，仍可确认该组合';
    renderRecorder();
  }

  function handleRecorderKey(event) {
    if (!recorder.open) return;
    event.preventDefault();
    event.stopPropagation();
    const key = event.key;
    if (key === 'Escape') {
      closeRecorder();
      return;
    }
    if (key === 'Backspace') {
      if (recorder.keys.length) {
        recorder.keys.pop();
        recorderChanged();
      } else {
        recorder.notice = '没有可删除的键';
        renderRecorder();
      }
      return;
    }
    if (event.repeat) return;
    const code = event.code;
    const entry = code ? (state.catalog.get(code) || window.KeyBridgeKeys.get(code)) : null;
    if (!entry) {
      recorder.notice = '该键不支持：' + (code || key || '未知键');
      renderRecorder();
      return;
    }
    if (recorder.keys.length >= 3) {
      recorder.notice = '最多录制 3 个键，Backspace 可删除最后一个键';
      renderRecorder();
      return;
    }
    if (recorder.keys.some(function (item) { return item.code === entry.code; })) {
      recorder.notice = '该键已在组合中';
      renderRecorder();
      return;
    }
    recorder.keys.push(clone(entry));
    recorder.keys.sort(function (a, b) {
      return (b.modifier ? 1 : 0) - (a.modifier ? 1 : 0);
    });
    recorderChanged();
  }

  function confirmRecorder() {
    if (!recorder.open || !recorder.keys.length) return;
    const channel = getChannel(recorder.channelId);
    if (!channel) {
      closeRecorder();
      return;
    }
    channel.keys = clone(recorder.keys);
    state.reports[channel.id] = recorder.report || null;
    markDirty();
    closeRecorder();
    renderChannels();
    if (wizard.open) renderWizard();
    refreshReport(channel.id);
  }

  /* ===== 首次引导 ===== */

  function openWizard() {
    if (!state.config || wizard.open) return;
    const first = getChannel(1);
    if (!first) return;
    wizard.open = true;
    wizard.step = 1;
    wizard.baseline = clone(state.config);
    if (!first.keys) first.keys = [];
    first.readLine = null;
    const overlay = document.getElementById('wizard');
    if (overlay) overlay.classList.remove('hidden');
    renderWizard();
    window.setTimeout(function () {
      const next = document.getElementById('wizard-next');
      if (next) next.focus();
    }, 40);
  }

  function closeWizard() {
    if (!wizard.open || state.saving) return;
    const baseline = wizard.baseline;
    wizard.open = false;
    wizard.baseline = null;
    const overlay = document.getElementById('wizard');
    if (overlay) overlay.classList.add('hidden');
    if (baseline) state.config = baseline;
    markDirty();
    renderAll();
  }

  function dismissWizard() {
    wizard.open = false;
    wizard.baseline = null;
    const overlay = document.getElementById('wizard');
    if (overlay) overlay.classList.add('hidden');
  }

  function renderWizard() {
    if (!wizard.open || !state.config) return;
    const first = getChannel(1);
    if (!first) return;

    $$('.steps li').forEach(function (item) {
      const step = Number(item.getAttribute('data-step'));
      item.classList.toggle('active', step === wizard.step);
      item.classList.toggle('done', step < wizard.step);
    });
    $$('[data-wizard-step]').forEach(function (section) {
      section.classList.toggle('hidden', Number(section.getAttribute('data-wizard-step')) !== wizard.step);
    });

    $$('.option-card').forEach(function (card) {
      card.classList.toggle('active', card.getAttribute('data-source') === first.source);
    });
    const rtsNote = document.getElementById('wizard-rts-note');
    if (rtsNote) rtsNote.classList.toggle('hidden', first.source !== 'rts');
    const sourceHint = document.getElementById('wizard-source-hint');
    if (sourceHint) {
      sourceHint.textContent = first.source === 'cts'
        ? '单通道配置：当前读取 CTS#，保存后可在卡片里修改触发引脚。'
        : '单通道配置：当前实际读取 DSR#，保存后可在卡片里修改触发引脚。';
    }

    const keysHost = document.getElementById('wizard-keys');
    if (keysHost) {
      renderKeychips(keysHost, first.keys);
      if (!first.keys.length) {
        const empty = document.createElement('span');
        empty.className = 'recorder-empty';
        empty.textContent = '尚未录制，可跳过';
        keysHost.appendChild(empty);
      }
    }
    const keyHint = document.getElementById('wizard-key-hint');
    if (keyHint) {
      const report = state.reports[1];
      if (!first.keys.length) keyHint.textContent = '按下的键会立即做冲突检测。';
      else if (report) keyHint.textContent = reportText(report);
      else keyHint.textContent = '按下的键会立即做冲突检测。';
    }

    const debounce = state.config.serial.debounceMs;
    const range = document.getElementById('wizard-debounce-range');
    const number = document.getElementById('wizard-debounce-number');
    if (range) {
      if (document.activeElement !== range) range.value = debounce;
      range.style.setProperty('--fill', fillPercent(debounce));
    }
    if (number && document.activeElement !== number) number.value = debounce;
    const invert = document.getElementById('wizard-invert');
    if (invert) invert.checked = !!state.config.serial.invert;
    $$('#wizard-mode .seg-btn').forEach(function (button) {
      button.classList.toggle('active', button.getAttribute('data-wmode') === first.mode);
    });
    const modeHint = document.getElementById('wizard-mode-hint');
    if (modeHint) {
      modeHint.textContent = first.mode === 'toggle'
        ? '点开点关：按一次按下，再按一次释放。'
        : '点动：按住触发，松开释放。';
    }

    const back = document.getElementById('wizard-back');
    if (back) {
      back.classList.toggle('hidden', wizard.step === 1);
      back.disabled = state.saving;
    }
    const next = document.getElementById('wizard-next');
    if (next) {
      next.disabled = state.saving;
      if (wizard.step === 3) next.textContent = '完成并保存';
      else if (wizard.step === 2) next.textContent = first.keys.length ? '下一步' : '跳过并继续';
      else next.textContent = '下一步';
    }
    const close = document.getElementById('wizard-close');
    if (close) close.disabled = state.saving;
  }

  function wizardSelectSource(source) {
    if (!wizard.open) return;
    const first = getChannel(1);
    if (!first) return;
    first.source = source === 'rts' ? 'rts' : 'cts';
    first.readLine = null;
    markDirty();
    renderWizard();
  }

  function wizardDebounce(value, sourceElement) {
    if (!state.config || value === '') return;
    const next = clampInt(value, 1, 300, state.config.serial.debounceMs);
    state.config.serial.debounceMs = next;
    const range = document.getElementById('wizard-debounce-range');
    const number = document.getElementById('wizard-debounce-number');
    if (range) {
      range.value = next;
      range.style.setProperty('--fill', fillPercent(next));
    }
    if (number && sourceElement !== number) number.value = next;
    markDirty();
    renderSignalPanel();
  }

  function wizardNext() {
    if (!wizard.open || state.saving) return;
    if (wizard.step < 3) {
      wizard.step += 1;
      renderWizard();
      return;
    }
    finishWizard();
  }

  function wizardBack() {
    if (!wizard.open || state.saving) return;
    if (wizard.step > 1) {
      wizard.step -= 1;
      renderWizard();
    }
  }

  async function finishWizard() {
    if (!wizard.open || state.saving) return;
    const first = getChannel(1);
    if (!first) return;
    first.readLine = null;
    state.config.app.setupCompleted = true;
    markDirty();
    const ok = await saveAll({ successText: '设置已保存，可以开始使用' });
    if (!ok) {
      renderWizard();
      return;
    }
    dismissWizard();
    renderAll();
    refreshReports();
  }

  /* ===== 通用确认框 ===== */

  function openConfirm(options) {
    const opts = options || {};
    if (confirmState.open) closeConfirm(false);
    const overlay = document.getElementById('confirm');
    const title = document.getElementById('confirm-title');
    const lead = document.getElementById('confirm-lead');
    const body = document.getElementById('confirm-body');
    const ok = document.getElementById('confirm-ok');
    const cancel = document.getElementById('confirm-cancel');
    if (title) title.textContent = opts.title || '请确认';
    if (lead) {
      if (opts.lead) {
        lead.textContent = opts.lead;
        lead.classList.remove('hidden');
      } else {
        lead.textContent = '';
        lead.classList.add('hidden');
      }
    }
    if (body) {
      body.textContent = '';
      if (opts.body) body.appendChild(opts.body);
      else if (opts.message) {
        const paragraph = document.createElement('p');
        paragraph.className = 'modal-lead';
        paragraph.textContent = opts.message;
        body.appendChild(paragraph);
      }
    }
    if (ok) {
      ok.textContent = opts.confirmText || '确定';
      ok.className = 'btn ' + (opts.tone === 'danger' ? 'btn-danger' : 'btn-primary');
    }
    if (cancel) cancel.textContent = opts.cancelText || '取消';
    confirmState.open = true;
    if (overlay) overlay.classList.remove('hidden');
    window.setTimeout(function () {
      if (cancel) cancel.focus();
    }, 30);
    return new Promise(function (resolve) {
      confirmState.resolve = resolve;
    });
  }

  function closeConfirm(result) {
    if (!confirmState.open) return;
    confirmState.open = false;
    const overlay = document.getElementById('confirm');
    if (overlay) overlay.classList.add('hidden');
    const resolve = confirmState.resolve;
    confirmState.resolve = null;
    if (resolve) resolve(!!result);
  }

  /* ===== 静态事件绑定 ===== */

  function bindStaticEvents() {
    // 文本/下拉框失焦后补一次自动应用，避免“改了但停在输入框里没生效”
    document.addEventListener('focusout', function () {
      if (!state.dirty || state.saving) return;
      window.setTimeout(function () {
        if (!state.dirty || state.saving) return;
        if (wizard.open || recorder.open || confirmState.open) return;
        flushAutoSave();
      }, 120);
    });
    const saveButton = document.getElementById('save-btn');
    if (saveButton) saveButton.addEventListener('click', function () { saveAll(); });

    const themeButton = document.getElementById('theme-btn');
    if (themeButton) themeButton.addEventListener('click', cycleTheme);

    const trayButton = document.getElementById('tray-btn');
    if (trayButton) trayButton.addEventListener('click', hideToTray);

    const pauseToggle = document.getElementById('pause-toggle');
    if (pauseToggle) {
      pauseToggle.addEventListener('change', function (event) {
        setPaused(!!event.target.checked);
      });
    }

    const refresh = document.getElementById('refresh-ports');
    if (refresh) refresh.addEventListener('click', function () { loadPorts(true); });

    const portSelect = document.getElementById('port-select');
    if (portSelect) portSelect.addEventListener('change', function (event) { onPortChange(event.target.value); });

    const connect = document.getElementById('connect-btn');
    if (connect) connect.addEventListener('click', toggleConnection);

    const autoConnect = document.getElementById('auto-connect');
    if (autoConnect) {
      autoConnect.addEventListener('change', function (event) {
        state.config.serial.autoConnect = !!event.target.checked;
        markDirty();
      });
    }

    const poll = document.getElementById('poll-interval');
    if (poll) poll.addEventListener('change', function (event) { onPollIntervalChange(event.target.value); });

    const baud = document.getElementById('baud-rate');
    if (baud) baud.addEventListener('change', function (event) { onBaudRateChange(event.target.value); });

    const invert = document.getElementById('invert-toggle');
    if (invert) {
      invert.addEventListener('change', function (event) {
        state.config.serial.invert = !!event.target.checked;
        markDirty();
      });
    }

    const debounceRange = document.getElementById('debounce-range');
    if (debounceRange) {
      debounceRange.addEventListener('input', function (event) {
        onDebounceChange(event.target.value, event.target);
      });
    }
    const debounceNumber = document.getElementById('debounce-number');
    if (debounceNumber) {
      debounceNumber.addEventListener('change', function (event) {
        const next = clampInt(event.target.value, 1, 300, state.config.serial.debounceMs);
        event.target.value = next;
        onDebounceChange(next, event.target);
      });
    }

    [
      ['close-to-tray', 'closeToTray'],
      ['notification', 'notification'],
      ['sound', 'sound'],
      ['start-minimized', 'startMinimized'],
      ['autostart', 'autostart']
    ].forEach(function (pair) {
      const input = document.getElementById(pair[0]);
      if (!input) return;
      input.addEventListener('change', function (event) {
        state.config.app[pair[1]] = !!event.target.checked;
        markDirty();
      });
    });

    $$('#send-mode .seg-btn').forEach(function (button) {
      button.addEventListener('click', function () {
        state.config.app.sendMode = button.getAttribute('data-send') === 'scan' ? 'scan' : 'vk';
        markDirty();
        renderPrefs();
        renderFooter();
      });
    });

    const rerun = document.getElementById('rerun-wizard');
    if (rerun) rerun.addEventListener('click', openWizard);

    const restartAdmin = document.getElementById('restart-admin-btn');
    if (restartAdmin) restartAdmin.addEventListener('click', restartAsAdmin);

    const quit = document.getElementById('quit-app');
    if (quit) quit.addEventListener('click', quitApp);

    const clearLogsButton = document.getElementById('clear-logs');
    if (clearLogsButton) clearLogsButton.addEventListener('click', clearLogs);

    const channelList = document.getElementById('channel-list');
    if (channelList) {
      channelList.addEventListener('click', onChannelClick);
      channelList.addEventListener('change', onChannelChange);
    }

    bindWizardEvents();
    bindRecorderEvents();
    bindConfirmEvents();
    document.addEventListener('keydown', onGlobalKeydown, true);
  }

  function bindWizardEvents() {
    const close = document.getElementById('wizard-close');
    if (close) close.addEventListener('click', closeWizard);
    const back = document.getElementById('wizard-back');
    if (back) back.addEventListener('click', wizardBack);
    const next = document.getElementById('wizard-next');
    if (next) next.addEventListener('click', wizardNext);

    $$('.option-card').forEach(function (card) {
      card.addEventListener('click', function () {
        wizardSelectSource(card.getAttribute('data-source'));
      });
    });

    const record = document.getElementById('wizard-record');
    if (record) record.addEventListener('click', function () { openRecorder(1); });

    const clear = document.getElementById('wizard-clear');
    if (clear) {
      clear.addEventListener('click', function () {
        if (!wizard.open) return;
        const first = getChannel(1);
        if (!first) return;
        first.keys = [];
        state.reports[1] = null;
        markDirty();
        renderWizard();
        renderChannels();
      });
    }

    const range = document.getElementById('wizard-debounce-range');
    if (range) {
      range.addEventListener('input', function (event) {
        wizardDebounce(event.target.value, event.target);
      });
    }
    const number = document.getElementById('wizard-debounce-number');
    if (number) {
      number.addEventListener('change', function (event) {
        const next = clampInt(event.target.value, 1, 300, state.config.serial.debounceMs);
        event.target.value = next;
        wizardDebounce(next, event.target);
      });
    }
    const invert = document.getElementById('wizard-invert');
    if (invert) {
      invert.addEventListener('change', function (event) {
        state.config.serial.invert = !!event.target.checked;
        markDirty();
      });
    }
    $$('#wizard-mode .seg-btn').forEach(function (button) {
      button.addEventListener('click', function () {
        if (!wizard.open) return;
        const first = getChannel(1);
        if (!first) return;
        first.mode = button.getAttribute('data-wmode') === 'toggle' ? 'toggle' : 'momentary';
        markDirty();
        renderWizard();
      });
    });

    const overlay = document.getElementById('wizard');
    if (overlay) {
      overlay.addEventListener('click', function (event) {
        if (event.target === overlay) closeWizard();
      });
    }
  }

  function bindRecorderEvents() {
    const close = document.getElementById('recorder-close');
    if (close) close.addEventListener('click', function () { closeRecorder(); });
    const cancel = document.getElementById('recorder-cancel');
    if (cancel) cancel.addEventListener('click', function () { closeRecorder(); });
    const clear = document.getElementById('recorder-clear');
    if (clear) {
      clear.addEventListener('click', function () {
        if (!recorder.open || !recorder.keys.length) return;
        recorder.keys = [];
        recorderChanged();
      });
    }
    const confirm = document.getElementById('recorder-confirm');
    if (confirm) confirm.addEventListener('click', confirmRecorder);

    const overlay = document.getElementById('recorder');
    if (overlay) {
      overlay.addEventListener('click', function (event) {
        if (event.target === overlay) closeRecorder();
      });
    }
  }

  function bindConfirmEvents() {
    const ok = document.getElementById('confirm-ok');
    if (ok) ok.addEventListener('click', function () { closeConfirm(true); });
    const cancel = document.getElementById('confirm-cancel');
    if (cancel) cancel.addEventListener('click', function () { closeConfirm(false); });
    const overlay = document.getElementById('confirm');
    if (overlay) {
      overlay.addEventListener('click', function (event) {
        if (event.target === overlay) closeConfirm(false);
      });
    }
  }

  function onGlobalKeydown(event) {
    if (recorder.open) {
      handleRecorderKey(event);
      return;
    }
    if (event.key === 'Escape') {
      if (confirmState.open) {
        event.preventDefault();
        closeConfirm(false);
        return;
      }
      if (wizard.open) {
        event.preventDefault();
        closeWizard();
        return;
      }
    }
    const modifier = event.ctrlKey || event.metaKey;
    if (modifier && (event.key === 's' || event.key === 'S')) {
      event.preventDefault();
      if (!confirmState.open && !wizard.open) saveAll();
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', boot);
  } else {
    boot();
  }
})();
