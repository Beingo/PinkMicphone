/* KeyBridge 浏览器预览用模拟后端
 * 只在 window.__TAURI__ 不存在（或 ?mock=1 强制）时使用；数据形状严格对齐 docs/IPC.md。
 */
(function () {
  'use strict';

  const Keys = window.KeyBridgeKeys;
  const clone = function (value) {
    return JSON.parse(JSON.stringify(value));
  };
  const now = function () {
    return Date.now();
  };
  const wait = function (ms) {
    return new Promise(function (resolve) {
      window.setTimeout(resolve, ms);
    });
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

  const PORTS = [
    { name: 'COM3', friendlyName: 'USB-SERIAL CH340 (COM3)', vid: 6790, pid: 29987, isCh340: true },
    { name: 'COM7', friendlyName: 'USB-SERIAL CH340 (COM7)', vid: 6790, pid: 29987, isCh340: true },
    { name: 'COM11', friendlyName: 'USB Serial Port (COM11)', vid: 1027, pid: 24577, isCh340: false }
  ];

  const RESERVED = [
    'Win + L', 'Win + D', 'Win + E', 'Win + R', 'Win + Tab', 'Alt + Tab', 'Alt + F4',
    'Ctrl + Alt + Delete', 'Ctrl + Shift + Esc', 'Win + Shift + S'
  ];
  const OCCUPIED = ['Ctrl + Alt + M', 'Ctrl + Shift + F12', 'Alt + Space'];

  // 数值裁剪，非法输入回落到默认值
  function clamp(value, min, max, fallback) {
    const n = Number(value);
    if (!Number.isFinite(n)) return fallback;
    return Math.min(max, Math.max(min, Math.round(n)));
  }

  // 归一化按键：只保留目录中存在的键，最多 3 个，修饰键在前
  function normalizeKeys(keys) {
    const list = Array.isArray(keys) ? keys : [];
    const seen = Object.create(null);
    const result = [];
    list.forEach(function (key) {
      if (!key || typeof key.code !== 'string' || seen[key.code] || result.length >= 3) return;
      const hit = Keys.byCode.get(key.code);
      if (!hit) return;
      seen[key.code] = true;
      result.push(clone(hit));
    });
    result.sort(function (a, b) {
      return (b.modifier ? 1 : 0) - (a.modifier ? 1 : 0);
    });
    return result;
  }

  // 用户视角来源映射到实际读取的调制解调器线
  function effectiveLine(channel) {
    if (channel.readLine) return channel.readLine;
    return channel.source === 'rts' ? 'dsr' : 'cts';
  }

  // 单通道运行时快照
  function makeChannelRuntime(channel) {
    const line = effectiveLine(channel);
    const readable = line !== 'rts';
    return {
      id: channel.id,
      readable: readable,
      raw: readable ? false : null,
      stable: readable ? false : null,
      latched: false,
      lastTriggerAt: null,
      lastError: readable ? null : 'RTS 是输出线，Windows 无法读取；请改用 CTS/DSR'
    };
  }

  // 完整运行时快照
  function makeRuntime(config, status) {
    return {
      serialStatus: status || 'disconnected',
      portName: null,
      error: null,
      lines: { cts: false, dsr: false, dcd: false, ri: false, rts: true },
      channels: config.channels.map(makeChannelRuntime),
      paused: !!config.app.paused,
      elevated: false,
      configPath: 'C:\\Users\\example\\AppData\\Roaming\\KeyBridge\\config.json',
      version: '0.2.1',
      simulated: false
    };
  }

  // 校验并补齐保存的配置
  function sanitizeConfig(raw) {
    const source = raw && typeof raw === 'object' ? clone(raw) : {};
    const cfg = clone(DEFAULT_CONFIG);
    cfg.version = Number(source.version) || 1;

    const serial = source.serial && typeof source.serial === 'object' ? source.serial : {};
    cfg.serial = {
      portName: typeof serial.portName === 'string' && serial.portName ? serial.portName : null,
      autoConnect: serial.autoConnect !== false,
      invert: !!serial.invert,
      debounceMs: clamp(serial.debounceMs, 1, 300, 15),
      pollIntervalMs: clamp(serial.pollIntervalMs, 1, 20, 2),
      baudRate: clamp(serial.baudRate, 300, 921600, 9600)
    };

    const channels = Array.isArray(source.channels) ? source.channels : [];
    cfg.channels = [1].map(function (id) {
      const fallback = DEFAULT_CONFIG.channels[id - 1];
      const item = channels.find(function (ch) {
        return ch && Number(ch.id) === id;
      }) || fallback;
      const readLine = ['cts', 'dsr', 'dcd', 'ri', 'rts'].indexOf(item.readLine) >= 0 ? item.readLine : null;
      return {
        id: id,
        enabled: item.enabled !== false,
        source: item.source === 'rts' ? 'rts' : 'cts',
        readLine: readLine,
        keys: normalizeKeys(item.keys),
        mode: item.mode === 'toggle' ? 'toggle' : 'momentary'
      };
    });

    const app = source.app && typeof source.app === 'object' ? source.app : {};
    cfg.app = {
      closeToTray: app.closeToTray !== false,
      notification: app.notification !== false,
      sound: !!app.sound,
      startMinimized: !!app.startMinimized,
      autostart: !!app.autostart,
      sendMode: app.sendMode === 'scan' ? 'scan' : 'vk',
      paused: !!app.paused,
      setupCompleted: !!app.setupCompleted,
      logLimit: clamp(app.logLimit, 10, 500, 80)
    };
    return cfg;
  }

  function sameKeys(left, right) {
    if (!left.length || !right.length || left.length !== right.length) return false;
    const a = left.map(function (key) { return key.code; }).sort().join('|');
    const b = right.map(function (key) { return key.code; }).sort().join('|');
    return a === b;
  }

  function actionLabel(action) {
    const map = { pressed: '按下', released: '松开', latched: '锁存', unlatched: '解除锁存' };
    return map[action] || action;
  }

  // 初始日志（模拟模式启动记录）
  function seedLogs() {
    const t = now();
    return [
      { at: t - 5200, level: 'info', text: 'KeyBridge 已启动（浏览器预览，数据为模拟）' },
      { at: t - 4800, level: 'info', text: '等待连接串口' }
    ];
  }

  // 创建一个模拟 IPC 客户端
  function createApi() {
    const listeners = new Map();
    let config = clone(DEFAULT_CONFIG);
    let runtime = makeRuntime(config, 'disconnected');
    let logs = seedLogs();
    let held = { 1: false };
    const timers = {
      1: { press: 0, release: 0 }
    };

    // 向所有订阅者分发事件
    function emit(event, payload) {
      const group = listeners.get(event);
      if (!group) return;
      Array.from(group).forEach(function (handler) {
        try {
          handler(payload);
        } catch (err) {
          // 单个订阅者异常不影响其它订阅者
        }
      });
    }

    // 注册事件监听，返回取消函数
    function on(event, handler) {
      if (typeof handler !== 'function') return function () {};
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(handler);
      return function () {
        const group = listeners.get(event);
        if (group) group.delete(handler);
      };
    }

    // 追加日志并广播
    function addLog(level, text) {
      const entry = { at: now(), level: level, text: text };
      logs.push(entry);
      const limit = clamp(config.app.logLimit, 10, 500, 80);
      while (logs.length > limit) logs.shift();
      emit('log://entry', { entry: clone(entry) });
      return entry;
    }

    // 广播运行时快照
    function emitRuntime() {
      emit('runtime://changed', { runtime: clone(runtime) });
    }

    // 找到运行时通道
    function runtimeChannel(id) {
      return runtime.channels.find(function (ch) {
        return ch.id === id;
      }) || null;
    }

    // 清掉某通道的防抖定时器
    function clearChannelTimers(id) {
      window.clearTimeout(timers[id].press);
      window.clearTimeout(timers[id].release);
    }

    // 清掉全部定时器
    function clearAllTimers() {
      clearChannelTimers(1);
    }

    // 更新顶部指示线的电平
    function setLineState(channel, level) {
      const line = effectiveLine(channel);
      if (line !== 'rts' && Object.prototype.hasOwnProperty.call(runtime.lines, line)) {
        runtime.lines[line] = !!level;
      }
    }

    // 稳定“按下”边沿的业务处理
    function acceptPress(channel, channelRuntime) {
      held[channel.id] = true;
      if (!channel.enabled) {
        addLog('warn', '快捷键触发已停用，未触发');
        return;
      }
      if (config.app.paused) {
        addLog('info', '已暂停，忽略触发');
        return;
      }
      if (!channel.keys.length) {
        addLog('warn', '还没有设置快捷键，未发送按键');
        return;
      }
      let action = 'pressed';
      if (channel.mode === 'toggle') {
        channelRuntime.latched = !channelRuntime.latched;
        action = channelRuntime.latched ? 'latched' : 'unlatched';
      } else {
        channelRuntime.latched = false;
      }
      channelRuntime.lastTriggerAt = now();
      emit('trigger://fired', {
        channelId: channel.id,
        action: action,
        hotkeyLabel: Keys.labelOf(channel.keys),
        mode: channel.mode,
        at: channelRuntime.lastTriggerAt
      });
      addLog('trigger', '触发：' + Keys.labelOf(channel.keys) + '（' + actionLabel(action) + '）');
    }

    // 稳定“松开”边沿的业务处理
    function acceptRelease(channel, channelRuntime) {
      const wasHeld = held[channel.id];
      held[channel.id] = false;
      if (!wasHeld || !channel.enabled || config.app.paused || !channel.keys.length) return;
      if (channel.mode === 'toggle') return; // 点开点关松开不动作
      channelRuntime.lastTriggerAt = now();
      emit('trigger://fired', {
        channelId: channel.id,
        action: 'released',
        hotkeyLabel: Keys.labelOf(channel.keys),
        mode: channel.mode,
        at: channelRuntime.lastTriggerAt
      });
      addLog('trigger', '松开：' + Keys.labelOf(channel.keys));
    }

    // 模拟按下
    function simulatePress(args) {
      const id = Number(args && args.channelId);
      const channel = config.channels.find(function (ch) { return ch.id === id; });
      const channelRuntime = runtimeChannel(id);
      if (!channel || !channelRuntime) throw '未找到输入通道';
      if (!channelRuntime.readable) throw '触发线不可读，无法模拟';
      clearChannelTimers(id);
      channelRuntime.raw = true;
      setLineState(channel, true);
      runtime.simulated = true;
      emit('signal://changed', {
        channelId: id,
        raw: true,
        stable: channelRuntime.stable,
        readable: channelRuntime.readable,
        at: now()
      });
      emitRuntime();
      const debounce = Math.max(1, config.serial.debounceMs);
      timers[id].press = window.setTimeout(function () {
        channelRuntime.raw = true;
        if (channelRuntime.stable !== true) {
          channelRuntime.stable = true;
          emit('signal://changed', {
            channelId: id,
            raw: true,
            stable: true,
            readable: channelRuntime.readable,
            at: now()
          });
        }
        acceptPress(channel, channelRuntime);
        emitRuntime();
      }, debounce);
      return { runtime: clone(runtime) };
    }

    // 模拟松开
    function simulateRelease(args) {
      const id = Number(args && args.channelId);
      const channel = config.channels.find(function (ch) { return ch.id === id; });
      const channelRuntime = runtimeChannel(id);
      if (!channel || !channelRuntime) throw '未找到输入通道';
      if (!channelRuntime.readable) throw '触发线不可读，无法模拟';
      clearChannelTimers(id);
      channelRuntime.raw = false;
      setLineState(channel, false);
      runtime.simulated = true;
      emit('signal://changed', {
        channelId: id,
        raw: false,
        stable: channelRuntime.stable,
        readable: channelRuntime.readable,
        at: now()
      });
      emitRuntime();
      const debounce = Math.max(1, config.serial.debounceMs);
      timers[id].release = window.setTimeout(function () {
        channelRuntime.raw = false;
        if (channelRuntime.stable !== false) {
          channelRuntime.stable = false;
          emit('signal://changed', {
            channelId: id,
            raw: false,
            stable: false,
            readable: channelRuntime.readable,
            at: now()
          });
        }
        acceptRelease(channel, channelRuntime);
        emitRuntime();
      }, debounce);
      return { runtime: clone(runtime) };
    }

    // 冲突 / 可用性探测（模拟 Rust 端的三层判断）
    function probeHotkey(args) {
      const keys = normalizeKeys(args && args.keys);
      const channelId = Number(args && args.channelId);
      if (!keys.length) {
        return { level: 'none', kind: 'ok', message: '未设置快捷键' };
      }
      const other = config.channels.find(function (ch) {
        return ch.id !== channelId;
      });
      if (other && sameKeys(keys, other.keys)) {
        return {
          level: 'error',
          kind: 'duplicate',
          message: '与已绑定的快捷键重复，请修改'
        };
      }
      const combo = Keys.labelOf(keys);
      if (RESERVED.indexOf(combo) >= 0) {
        return {
          level: 'warn',
          kind: 'systemReserved',
          message: '该组合是 Windows 系统保留快捷键（' + combo + '），可能无法生效'
        };
      }
      if (keys.length === 1 && keys[0].modifier) {
        return {
          level: 'info',
          kind: 'singleModifier',
          message: '只绑定修饰键时，按下修饰键会直接发送，松开才释放'
        };
      }
      const nonModifiers = keys.filter(function (key) { return !key.modifier; });
      const hasModifier = keys.some(function (key) { return key.modifier; });
      if (!hasModifier || nonModifiers.length !== 1) {
        return {
          level: 'info',
          kind: 'unsupported',
          message: '该组合无法用系统热键接口探测（发送仍然可用）'
        };
      }
      if (OCCUPIED.indexOf(combo) >= 0) {
        return {
          level: 'warn',
          kind: 'registeredByOther',
          message: '该组合已被其他程序注册为全局热键（可能仍可用，但会被抢）'
        };
      }
      return { level: 'none', kind: 'ok', message: '可用：未发现重复或系统占用' };
    }

    // 连接串口（模拟约 400ms 的打开过程）
    async function connectPort(args) {
      if (runtime.serialStatus === 'online' || runtime.serialStatus === 'connecting') {
        throw '串口已经连接，请先断开';
      }
      const requested = args && typeof args.port === 'string' && args.port ? args.port : null;
      const ch340 = PORTS.find(function (port) { return port.isCh340; });
      const target = requested || config.serial.portName || (ch340 || PORTS[0]).name;
      runtime.serialStatus = 'connecting';
      runtime.portName = target;
      runtime.error = null;
      emitRuntime();
      addLog('info', '正在连接 ' + target + '…');
      await wait(420);
      runtime.serialStatus = 'online';
      runtime.portName = target;
      runtime.error = null;
      runtime.lines = { cts: false, dsr: false, dcd: false, ri: false, rts: true };
      config.serial.portName = target;
      emitRuntime();
      addLog('info', '已连接 ' + target + '（CTS 空闲）');
      return { runtime: clone(runtime) };
    }

    // 断开串口并复位通道电平
    function disconnectPort() {
      const wasPort = runtime.portName;
      clearAllTimers();
      held = { 1: false };
      runtime.serialStatus = 'disconnected';
      runtime.error = null;
      runtime.lines = { cts: false, dsr: false, dcd: false, ri: false, rts: true };
      runtime.channels.forEach(function (channelRuntime) {
        channelRuntime.raw = channelRuntime.readable ? false : null;
        channelRuntime.stable = channelRuntime.readable ? false : null;
        channelRuntime.latched = false;
      });
      emitRuntime();
      if (wasPort) addLog('info', '已断开 ' + wasPort);
      return { runtime: clone(runtime) };
    }

    // 全局暂停开关
    function setPaused(args) {
      const paused = !!(args && args.paused);
      config.app.paused = paused;
      runtime.paused = paused;
      addLog('info', paused ? '已暂停触发' : '已恢复触发');
      emitRuntime();
      return { runtime: clone(runtime) };
    }

    const handlers = {
      get_state: function () {
        return { config: clone(config), runtime: clone(runtime) };
      },

      save_config: function (args) {
        const raw = args && args.config;
        if (!raw || !Array.isArray(raw.channels)) throw '配置数据不完整，无法保存';
        const next = sanitizeConfig(raw);
        next.channels.forEach(function (channel) {
          const channelRuntime = runtimeChannel(channel.id);
          if (!channelRuntime) return;
          const readable = effectiveLine(channel) !== 'rts';
          const wasReadable = channelRuntime.readable;
          channelRuntime.readable = readable;
          if (!readable) {
            channelRuntime.raw = null;
            channelRuntime.stable = null;
            channelRuntime.lastError = 'RTS 是输出线，Windows 无法读取；请改用 CTS/DSR';
          } else {
            channelRuntime.lastError = null;
            if (!wasReadable) {
              channelRuntime.raw = false;
              channelRuntime.stable = false;
            }
          }
        });
        config = clone(next);
        runtime.paused = !!config.app.paused;
        addLog('info', '配置已保存并生效');
        emitRuntime();
        return { config: clone(config), runtime: clone(runtime) };
      },

      list_ports: async function () {
        await wait(140);
        return clone(PORTS);
      },

      connect: function (args) {
        return connectPort(args);
      },

      disconnect: function () {
        return disconnectPort();
      },

      probe_hotkey: function (args) {
        return probeHotkey(args);
      },

      set_paused: function (args) {
        return setPaused(args);
      },

      simulate_press: function (args) {
        return simulatePress(args);
      },

      simulate_release: function (args) {
        return simulateRelease(args);
      },

      get_key_catalog: function () {
        return clone(Keys.catalog);
      },

      get_logs: function () {
        return clone(logs);
      },

      clear_logs: function () {
        logs = [];
        return {};
      },

      hide_window: function () {
        addLog('info', '已请求隐藏到托盘（浏览器预览不会隐藏窗口）');
        return {};
      },

      quit_app: function () {
        addLog('info', '已请求退出程序（浏览器预览不会退出）');
        return {};
      },

      restart_as_admin: function () {
        addLog('info', '已请求以管理员身份重启（浏览器预览无法重启）');
        return {};
      }
    };

    // 模拟异步 invoke：异常统一转成字符串 reject
    function invoke(command, args) {
      return new Promise(function (resolve, reject) {
        const handler = handlers[command];
        if (!handler) {
          reject('未知命令：' + command);
          return;
        }
        Promise.resolve()
          .then(function () {
            return handler(args || {});
          })
          .then(function (value) {
            resolve(value === undefined ? {} : value);
          }, function (err) {
            if (typeof err === 'string') {
              reject(err);
            } else if (err && typeof err.message === 'string') {
              reject(err.message);
            } else {
              reject('模拟后端执行失败');
            }
          });
      });
    }

    return { mode: 'mock', invoke: invoke, on: on };
  }

  window.KeyBridgeMock = {
    createApi: createApi,
    defaultConfig: function () {
      return clone(DEFAULT_CONFIG);
    },
    defaultRuntime: function (config) {
      return makeRuntime(clone(config || DEFAULT_CONFIG), 'disconnected');
    }
  };
})();
