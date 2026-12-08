/* KeyBridge 按键目录
 * 与 Rust 端 keys.rs 的 KeyboardEvent.code 命名保持一致，供录制弹窗、冲突提示与 mock 使用。
 */
(function () {
  'use strict';

  const catalog = [];

  // 登记一个按键（code 对齐浏览器 KeyboardEvent.code）
  function add(code, label, vk, scan, extended, modifier) {
    catalog.push({
      code: code,
      label: label,
      vk: vk,
      scan: scan,
      extended: !!extended,
      modifier: !!modifier
    });
  }

  /* ===== 修饰键 ===== */
  add('ControlLeft', 'Ctrl', 17, 29, false, true);
  add('ControlRight', '右 Ctrl', 17, 29, true, true);
  add('AltLeft', 'Alt', 18, 56, false, true);
  add('AltRight', '右 Alt', 18, 56, true, true);
  add('ShiftLeft', 'Shift', 16, 42, false, true);
  add('ShiftRight', '右 Shift', 16, 54, false, true);
  add('MetaLeft', 'Win', 91, 91, true, true);
  add('MetaRight', '右 Win', 92, 92, true, true);

  /* ===== 字母 ===== */
  const letterScans = {
    A: 30, B: 48, C: 46, D: 32, E: 18, F: 33, G: 34, H: 35, I: 23, J: 36, K: 37,
    L: 38, M: 50, N: 49, O: 24, P: 25, Q: 16, R: 19, S: 31, T: 20, U: 22, V: 47,
    W: 17, X: 45, Y: 21, Z: 44
  };
  'ABCDEFGHIJKLMNOPQRSTUVWXYZ'.split('').forEach(function (ch) {
    add('Key' + ch, ch, ch.charCodeAt(0), letterScans[ch], false, false);
  });

  /* ===== 主键区数字 ===== */
  const digitScans = { 1: 2, 2: 3, 3: 4, 4: 5, 5: 6, 6: 7, 7: 8, 8: 9, 9: 10, 0: 11 };
  '1234567890'.split('').forEach(function (ch) {
    add('Digit' + ch, ch, ch === '0' ? 48 : 48 + Number(ch), digitScans[ch], false, false);
  });

  /* ===== 功能键 F1–F24 ===== */
  const fScans = [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88];
  for (let i = 1; i <= 24; i += 1) {
    add('F' + i, 'F' + i, 111 + i, i <= 12 ? fScans[i - 1] : 99 + (i - 12), false, false);
  }

  /* ===== 方向键（扩展键） ===== */
  add('ArrowUp', '↑', 38, 72, true, false);
  add('ArrowDown', '↓', 40, 80, true, false);
  add('ArrowLeft', '←', 37, 75, true, false);
  add('ArrowRight', '→', 39, 77, true, false);

  /* ===== 编辑与导航 ===== */
  add('Backspace', 'Backspace', 8, 14, false, false);
  add('Tab', 'Tab', 9, 15, false, false);
  add('Enter', 'Enter', 13, 28, false, false);
  add('Escape', 'Esc', 27, 1, false, false);
  add('Space', 'Space', 32, 57, false, false);
  add('CapsLock', 'CapsLock', 20, 58, false, false);
  add('Insert', 'Insert', 45, 82, true, false);
  add('Delete', 'Delete', 46, 83, true, false);
  add('Home', 'Home', 36, 71, true, false);
  add('End', 'End', 35, 79, true, false);
  add('PageUp', 'PageUp', 33, 73, true, false);
  add('PageDown', 'PageDown', 34, 81, true, false);
  add('PrintScreen', 'PrtSc', 44, 55, true, false);
  add('ScrollLock', 'ScrLk', 145, 70, false, false);
  add('Pause', 'Pause', 19, 69, false, false);
  add('NumLock', 'NumLock', 144, 69, true, false);

  /* ===== 小键盘 ===== */
  const numpadScans = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];
  for (let i = 0; i <= 9; i += 1) {
    add('Numpad' + i, 'Num' + i, 96 + i, numpadScans[i], false, false);
  }
  add('NumpadMultiply', 'Num*', 106, 55, false, false);
  add('NumpadAdd', 'Num+', 107, 78, false, false);
  add('NumpadSubtract', 'Num-', 109, 74, false, false);
  add('NumpadDecimal', 'Num.', 110, 83, false, false);
  add('NumpadDivide', 'Num/', 111, 53, true, false);

  /* ===== 标点符号 ===== */
  add('Semicolon', ';', 186, 39, false, false);
  add('Equal', '=', 187, 13, false, false);
  add('Comma', ',', 188, 51, false, false);
  add('Minus', '-', 189, 12, false, false);
  add('Period', '.', 190, 52, false, false);
  add('Slash', '/', 191, 53, false, false);
  add('Backquote', '`', 192, 41, false, false);
  add('BracketLeft', '[', 219, 26, false, false);
  add('Backslash', '\\', 220, 43, false, false);
  add('BracketRight', ']', 221, 27, false, false);
  add('Quote', "'", 222, 40, false, false);

  const byCode = new Map();
  catalog.forEach(function (key) {
    byCode.set(key.code, key);
  });

  // 按 code 取按键定义
  function get(code) {
    return byCode.get(code) || null;
  }

  // 去重、修饰键前置、限制 3 键，返回目录中的规范对象
  function normalize(keys) {
    const list = Array.isArray(keys) ? keys : [];
    const seen = Object.create(null);
    const result = [];
    list.forEach(function (key) {
      if (!key || typeof key.code !== 'string' || seen[key.code]) return;
      const hit = byCode.get(key.code);
      if (!hit) return;
      seen[key.code] = true;
      result.push({
        code: hit.code,
        label: hit.label,
        vk: hit.vk,
        scan: hit.scan,
        extended: hit.extended,
        modifier: hit.modifier
      });
    });
    result.sort(function (a, b) {
      return (b.modifier ? 1 : 0) - (a.modifier ? 1 : 0);
    });
    return result.slice(0, 3);
  }

  // 生成展示用快捷键文本，例如 "Ctrl + M"
  function labelOf(keys) {
    const list = Array.isArray(keys) ? keys : [];
    if (!list.length) return '未设置';
    return list.map(function (key) {
      return key.label || key.code;
    }).join(' + ');
  }

  window.KeyBridgeKeys = {
    catalog: catalog,
    byCode: byCode,
    get: get,
    normalize: normalize,
    labelOf: labelOf
  };
})();
