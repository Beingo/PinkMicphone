//! 配置读写：`%APPDATA%\KeyBridge\config.json`（开发机上退化为 `~/.config/keybridge`）。

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{Config, CONFIG_VERSION, MAX_CHANNELS};

/// 配置目录。
pub fn data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("KeyBridge");
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".keybridge");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".config").join("keybridge");
        }
    }
    PathBuf::from(".keybridge")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// 读取配置；文件不存在时返回默认配置。
pub fn load() -> Config {
    let path = config_path();
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                let from_version = cfg.version;
                sanitize(&mut cfg);
                // 0.2.0 的“信号取反”布尔含义与 0.2.1 相反：升级时翻转一次并立即落盘，
                // 保持用户原有硬件行为。
                if flip_legacy_invert(&mut cfg, from_version) {
                    if let Err(err) = save(&cfg) {
                        eprintln!("0.2.1 极性迁移已生效，但保存配置失败：{err}");
                    }
                }
                cfg
            }
            Err(err) => {
                // 备份坏文件，避免用户数据无声丢失
                let backup = path.with_extension(format!(
                    "broken-{}.json",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ));
                let _ = fs::copy(&path, &backup);
                eprintln!("配置解析失败（{err}），已备份到 {}", backup.display());
                Config::default()
            }
        },
        Err(_) => Config::default(),
    }
}

/// 原子写入配置。
pub fn save(cfg: &Config) -> Result<(), String> {
    let dir = data_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = config_path();
    let tmp = dir.join("config.json.tmp");
    let text = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("写入临时配置失败: {e}"))?;
        f.write_all(text.as_bytes()).map_err(|e| format!("写入配置失败: {e}"))?;
        f.sync_all().ok();
    }
    // Windows 上 rename 不能覆盖已存在文件，先删再改名
    let _ = fs::remove_file(&path);
    fs::rename(&tmp, &path).map_err(|e| format!("替换配置失败: {e}"))?;
    Ok(())
}

/// 0.2.0（config version 2）的 invert 布尔含义与 0.2.1 相反：返回 true 表示已翻转。
///
/// 0.2.0 把“有效电平”当成了松开，用户只能打开取反才正常；0.2.1 修正默认映射后，
/// 旧的 `invert` 需要翻转一次才能让同一套硬件保持原来的触发方向。
fn flip_legacy_invert(cfg: &mut Config, from_version: u32) -> bool {
    if from_version == 2 {
        cfg.serial.invert = !cfg.serial.invert;
        true
    } else {
        false
    }
}

/// 校正非法值，保证运行期安全。
pub fn sanitize(cfg: &mut Config) {
    cfg.version = CONFIG_VERSION;
    cfg.serial.debounce_ms = cfg.serial.debounce_ms.clamp(1, 300);
    cfg.serial.poll_interval_ms = cfg.serial.poll_interval_ms.clamp(1, 20);
    if cfg.serial.baud_rate == 0 {
        cfg.serial.baud_rate = 9600;
    }
    if cfg.app.log_limit < 10 {
        cfg.app.log_limit = 10;
    }

    // 只保留一路：旧配置（两条通道）静默迁移到通道 1，通道 2 丢弃
    cfg.channels.truncate(MAX_CHANNELS);
    if cfg.channels.is_empty() {
        cfg.channels = Config::default().channels;
    }
    for ch in cfg.channels.iter_mut() {
        ch.id = 1;
        ch.keys.truncate(3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polarity_migration_flips_only_v2() {
        // 0.2.0（version 2）的取反布尔含义相反：升级时翻转一次
        let mut v2 = Config::default();
        v2.version = 2;
        v2.serial.invert = true;
        let from2 = v2.version;
        sanitize(&mut v2);
        assert!(flip_legacy_invert(&mut v2, from2));
        assert_eq!(v2.version, CONFIG_VERSION);
        assert!(!v2.serial.invert);

        // 反相硬件用户：0.2.0 里 invert=false 是正常的，升级后应变成 true
        let mut v2b = Config::default();
        v2b.version = 2;
        v2b.serial.invert = false;
        let from2b = v2b.version;
        sanitize(&mut v2b);
        assert!(flip_legacy_invert(&mut v2b, from2b));
        assert!(v2b.serial.invert);

        // 0.1.x / 0.2.1 的配置不应被改动
        let mut v1 = Config::default();
        v1.version = 1;
        v1.serial.invert = true;
        let from1 = v1.version;
        sanitize(&mut v1);
        assert!(!flip_legacy_invert(&mut v1, from1));
        assert!(v1.serial.invert);
    }

    #[test]
    fn sanitize_clamps_values() {
        let mut cfg = Config::default();
        cfg.serial.debounce_ms = 0;
        cfg.serial.poll_interval_ms = 999;
        cfg.channels[0].keys.clear();
        sanitize(&mut cfg);
        assert_eq!(cfg.serial.debounce_ms, 1);
        assert_eq!(cfg.serial.poll_interval_ms, 20);
        assert_eq!(cfg.version, CONFIG_VERSION);
        assert_eq!(cfg.channels.len(), 1);
        assert_eq!(cfg.channels[0].id, 1);
    }

    #[test]
    fn legacy_two_channels_collapse_to_one() {
        let mut cfg = Config::default();
        let second = crate::model::Channel {
            id: 2,
            enabled: true,
            source: crate::model::LineSource::Rts,
            read_line: None,
            keys: Vec::new(),
            mode: crate::model::TriggerMode::Toggle,
        };
        cfg.channels.push(second);
        sanitize(&mut cfg);
        assert_eq!(cfg.channels.len(), 1);
        assert_eq!(cfg.channels[0].id, 1);
    }
}
