//! 串口枚举 / 打开 / 读线（backend 实现，见 docs/ARCH.md §4.2）。
//!
//! 枚举分两步：
//! 1. `serialport::available_ports()` 拿到系统实际存在的 COM 名（唯一可靠来源）；
//! 2. SetupAPI 枚举 COM 端口设备接口，补全友好名（形如 “USB-SERIAL CH340 (COM3)”）
//!    并从硬件 ID 里解析 `VID` / `PID`，`VID == 0x1A86` 即 CH340。
//!
//! 第 2 步是纯增强：任何 SetupAPI 调用失败都降级为 `None` / 不标记，绝不 panic，
//! 也不影响串口列表本身。

use std::collections::HashMap;
use std::time::Duration;

use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
use windows::core::PCWSTR;
use windows::Win32::System::Ioctl::GUID_DEVINTERFACE_COMPORT;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, SetupDiGetDevicePropertyW, SetupDiGetDeviceRegistryPropertyW,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SETUP_DI_REGISTRY_PROPERTY,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SPDRP_FRIENDLYNAME, SPDRP_HARDWAREID,
};
use windows::Win32::Devices::Properties::{
    DEVPROPTYPE, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_HardwareIds,
};
use windows::Win32::Foundation::DEVPROPKEY;

use crate::model::{LineBits, PortInfo};

/// WCH（沁恒）USB 转串口芯片的 USB Vendor ID。
const CH340_VID: u16 = 0x1A86;

/// 读取超时。engine 每 2ms 采样一次，50ms 足够让偶发调度抖动不至于误判断开。
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// 设备接口枚举上限，防止驱动异常时死循环。
const MAX_INTERFACES: u32 = 256;

/// SetupAPI 补全出来的附加信息。
#[derive(Default)]
struct PortExtras {
    friendly_name: Option<String>,
    vid: Option<u16>,
    pid: Option<u16>,
}

/// 列出当前系统串口，并尽量补全友好名与 VID/PID。
///
/// 只读、幂等的枚举操作；SetupAPI 不可用时仍返回只有 `name` 的列表。
pub fn list_ports() -> Vec<PortInfo> {
    // SetupAPI 是纯增强：失败时得到空表，下面自然降级。
    let extras = enumerate_port_extras();

    let ports = match serialport::available_ports() {
        Ok(ports) => ports,
        Err(_) => return Vec::new(),
    };

    ports
        .into_iter()
        .map(|port| {
            let key = port.port_name.to_ascii_uppercase();
            match extras.get(&key) {
                Some(info) => PortInfo {
                    name: port.port_name,
                    friendly_name: info.friendly_name.clone(),
                    vid: info.vid,
                    pid: info.pid,
                    is_ch340: info.vid == Some(CH340_VID),
                },
                None => PortInfo {
                    name: port.port_name,
                    friendly_name: None,
                    vid: None,
                    pid: None,
                    is_ch340: false,
                },
            }
        })
        .collect()
}

/// 枚举 COM 端口设备接口，返回 `COM 名（大写）→ 附加信息`。
///
/// 整条链路都是“尽力而为”：拿不到设备信息集直接返回空表；单个设备的属性读取失败
/// 只跳过该设备。
fn enumerate_port_extras() -> HashMap<String, PortExtras> {
    let mut extras = HashMap::new();
    let interface_guid = GUID_DEVINTERFACE_COMPORT;

    // SAFETY: 传入的 GUID、空枚举器与窗口父句柄均为常量/空值，SetupAPI 只读取它们。
    // 返回值句柄由下面的 guard 负责销毁。
    let hdev = match unsafe {
        SetupDiGetClassDevsW(
            Some(&interface_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    } {
        Ok(handle) => handle,
        Err(_) => return extras,
    };

    /// 设备信息集守卫：任何提前返回都会释放 `HDEVINFO`。
    struct DeviceInfoSet(HDEVINFO);
    impl Drop for DeviceInfoSet {
        fn drop(&mut self) {
            // SAFETY: 句柄由 SetupDiGetClassDevsW 返回且尚未销毁，这里只调用一次。
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
    let _device_info_set = DeviceInfoSet(hdev);

    for index in 0..MAX_INTERFACES {
        // SAFETY: hdev 有效；cbSize 是 Win32 要求的结构大小，函数只会写入该结构。
        let mut interface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(hdev, None, &interface_guid, index, &mut interface_data)
        }
        .is_ok();
        if !ok {
            // 枚举结束（ERROR_NO_MORE_ITEMS）或其它的错误都直接停止。
            break;
        }

        let Some(device_info) = device_info_for_interface(hdev, &interface_data) else {
            continue;
        };
        let Some((com_name, info)) = port_extras_from_device(hdev, &device_info) else {
            continue;
        };
        extras.entry(com_name).or_insert(info);
    }

    extras
}

/// 通过设备接口详情拿到对应的 `SP_DEVINFO_DATA`（属性查询需要它）。
fn device_info_for_interface(
    hdev: HDEVINFO,
    interface_data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<SP_DEVINFO_DATA> {
    let mut device_info = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    let mut required_size = 0u32;

    // 第一次调用只查询所需缓冲区大小（预期返回 ERROR_INSUFFICIENT_BUFFER），
    // 同时让系统填好 device_info 的 cbSize 之外的信息。
    // SAFETY: hdev / interface_data 均有效，detail 缓冲区传 NULL 表示只查询大小，
    // device_info 由系统写入。
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            hdev,
            interface_data,
            None,
            0,
            Some(&mut required_size),
            Some(&mut device_info),
        )
    };
    if required_size == 0 {
        return None;
    }

    // 用 u64 数组分配，保证满足 SP_DEVICE_INTERFACE_DETAIL_DATA_W 的对齐要求；
    // 长度按 required_size 向上取整。
    let words = (required_size as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buffer: Vec<u64> = vec![0; words.max(1)];
    let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();

    // SAFETY: buffer 至少 required_size 字节且按 8 字节对齐；cbSize 必须由调用方按
    // Win32 规定填成结构体大小（x64 为 8，x86 为 6），之后系统会写入设备路径。
    let ok = unsafe {
        (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        SetupDiGetDeviceInterfaceDetailW(
            hdev,
            interface_data,
            Some(detail),
            required_size,
            None,
            Some(&mut device_info),
        )
        .is_ok()
    };
    if !ok {
        return None;
    }

    Some(device_info)
}

/// 从单个设备读取友好名与硬件 ID，并解析出 COM 名 / VID / PID。
fn port_extras_from_device(
    hdev: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<(String, PortExtras)> {
    // 友好名优先用 DEVPKEY_Device_FriendlyName（设备属性），失败时回退到
    // SetupAPI 的旧接口 SPDRP_FRIENDLYNAME。两者内容相同，保留两条路径兼容老驱动。
    let friendly_name = device_property_bytes(hdev, device_info, &DEVPKEY_Device_FriendlyName)
        .and_then(|bytes| utf16_string_from_bytes(&bytes))
        .or_else(|| {
            device_registry_bytes(hdev, device_info, SPDRP_FRIENDLYNAME)
                .and_then(|bytes| utf16_string_from_bytes(&bytes))
        });

    // 友好名里带 “(COM3)” 后缀，用它把设备映射回 serialport 的端口名。
    let com_name = com_name_from_text(friendly_name.as_deref()?)?;

    // 硬件 ID 是 REG_MULTI_SZ（例如 “USB\VID_1A86&PID_7523&REV_0254”）。
    let hardware_ids = device_property_bytes(hdev, device_info, &DEVPKEY_Device_HardwareIds)
        .or_else(|| device_registry_bytes(hdev, device_info, SPDRP_HARDWAREID))
        .map(|bytes| utf16_multi_from_bytes(&bytes))
        .unwrap_or_default();
    let (vid, pid) = parse_vid_pid(&hardware_ids);

    Some((com_name, PortExtras { friendly_name, vid, pid }))
}

/// 读取设备属性（DEVPKEY 路径）。失败返回 `None`。
fn device_property_bytes(
    hdev: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<Vec<u8>> {
    let mut property_type = DEVPROPTYPE::default();
    let mut required_size = 0u32;

    // 第一次只查询大小。属性不存在或驱动不支持时直接放弃。
    // SAFETY: 所有句柄/指针均有效；缓冲区传 None 表示只查询所需大小。
    let first = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            device_info,
            key,
            &mut property_type,
            None,
            Some(&mut required_size),
            0,
        )
    };
    if first.is_ok() || required_size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; required_size as usize];
    // SAFETY: buffer 长度等于系统刚刚返回的 required_size；其余参数同上。
    let second = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            device_info,
            key,
            &mut property_type,
            Some(&mut buffer[..]),
            Some(&mut required_size),
            0,
        )
    };
    second.ok().map(|_| buffer)
}

/// 读取设备注册表属性（SPDRP_* 旧接口）。失败返回 `None`。
fn device_registry_bytes(
    hdev: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: SETUP_DI_REGISTRY_PROPERTY,
) -> Option<Vec<u8>> {
    let mut data_type = 0u32;
    let mut required_size = 0u32;

    // SAFETY: 所有句柄/指针均有效；缓冲区传 None 表示只查询所需大小。
    let first = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            hdev,
            device_info,
            property,
            Some(&mut data_type as *mut u32),
            None,
            Some(&mut required_size),
        )
    };
    if first.is_ok() || required_size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; required_size as usize];
    // SAFETY: buffer 长度等于系统刚刚返回的 required_size。
    let second = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            hdev,
            device_info,
            property,
            Some(&mut data_type as *mut u32),
            Some(&mut buffer[..]),
            Some(&mut required_size),
        )
    };
    second.ok().map(|_| buffer)
}

/// 把 REG_SZ 风格的 UTF-16LE 字节转为去掉结尾 NUL 的字符串。
fn utf16_string_from_bytes(bytes: &[u8]) -> Option<String> {
    let units = utf16_units(bytes);
    let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    if end == 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&units[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 把 REG_MULTI_SZ 风格的 UTF-16LE 字节拆成多个非空字符串。
fn utf16_multi_from_bytes(bytes: &[u8]) -> Vec<String> {
    let units = utf16_units(bytes);
    let mut result = Vec::new();
    let mut start = 0usize;
    for (index, &unit) in units.iter().enumerate() {
        if unit != 0 {
            continue;
        }
        if index > start {
            let text = String::from_utf16_lossy(&units[start..index]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                result.push(trimmed.to_string());
            }
        }
        start = index + 1;
    }
    if start < units.len() {
        let text = String::from_utf16_lossy(&units[start..]);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            result.push(trimmed.to_string());
        }
    }
    result
}

/// UTF-16LE 字节流 → u16 序列；忽略末尾不完整的半个码元。
fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]])).collect()
}

/// 从友好名里解析端口名（“USB-SERIAL CH340 (COM3)” → “COM3”）。
///
/// 只认独立出现、且数字后是 `)` / 空格 / 结尾的 `COM数字`，避免把 “COM1” 错配到
/// “COM10”，也避免匹配设备名里的其它文本。
fn com_name_from_text(text: &str) -> Option<String> {
    let upper = text.to_ascii_uppercase();
    let mut cursor = 0usize;
    while let Some(offset) = upper[cursor..].find("COM") {
        let index = cursor + offset;
        let digits_start = index + 3;
        let digits: String =
            upper[digits_start..].chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if !digits.is_empty() && digits.len() <= 3 {
            let before_ok = index == 0
                || matches!(upper[..index].chars().next_back(), Some('(') | Some(' ') | Some('#'));
            let rest = &upper[digits_start + digits.len()..];
            let after_ok = rest.is_empty() || rest.starts_with(')') || rest.starts_with(' ');
            if before_ok && after_ok {
                return Some(format!("COM{digits}"));
            }
        }
        if digits_start >= upper.len() {
            break;
        }
        cursor = digits_start;
    }
    None
}

/// 从硬件 ID 列表里解析 VID / PID。
fn parse_vid_pid(hardware_ids: &[String]) -> (Option<u16>, Option<u16>) {
    for hardware_id in hardware_ids {
        let upper = hardware_id.to_ascii_uppercase();
        if let (Some(vid), Some(pid)) =
            (parse_hex_after(&upper, "VID_"), parse_hex_after(&upper, "PID_"))
        {
            return (Some(vid), Some(pid));
        }
    }
    (None, None)
}

/// 解析 `TAG_` 后面的 4 位十六进制数（例如 `VID_1A86`）。
fn parse_hex_after(text: &str, marker: &str) -> Option<u16> {
    let start = text.find(marker)? + marker.len();
    let tail = text.get(start..)?;
    let digits: String = tail.chars().take(4).collect();
    if digits.len() != 4 || !digits.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(&digits, 16).ok()
}

/// 已打开的串口句柄。
///
/// 所有串口操作都在 engine 线程内完成，不做跨线程共享。
pub struct SerialHandle {
    port: Box<dyn SerialPort>,
    name: String,
    /// 我们最后一次设置 RTS 的值（输出线，仅用于回填 `LineBits::rts`）。
    rts: bool,
}

impl SerialHandle {
    /// 打开并配置串口：8 数据位、无校验、1 停止位、无流控、读超时 50ms。
    ///
    /// 打开时把 RTS 拉到高电平（常见 CH340 模块用它做方向/供电控制）；个别虚拟串口
    /// 不支持 RTS 时只记录为低电平，不影响读取 CTS/DSR/DCD/RI。
    /// 失败返回包含串口名的中文错误。
    pub fn open(name: &str, baud: u32) -> Result<Self, String> {
        let mut port = serialport::new(name, baud)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(READ_TIMEOUT)
            .open()
            .map_err(|error| format!("无法打开串口 {name}：{error}"))?;

        let rts = match port.write_request_to_send(true) {
            Ok(()) => true,
            Err(_) => false,
        };

        Ok(Self { port, name: name.to_string(), rts })
    }

    /// 串口名（例如 `COM3`）。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 读取全部调制解调器输入线。任何 IO 错误都返回 `Err`，engine 据此断开重连。
    ///
    /// `rts` 字段回填我们最后一次设置的值（输出线，不参与触发）。
    pub fn read_lines(&mut self) -> Result<LineBits, String> {
        let cts = match self.port.read_clear_to_send() {
            Ok(level) => level,
            Err(error) => return Err(format!("读取串口 {} 的 CTS 状态失败：{error}", self.name)),
        };
        let dsr = match self.port.read_data_set_ready() {
            Ok(level) => level,
            Err(error) => return Err(format!("读取串口 {} 的 DSR 状态失败：{error}", self.name)),
        };
        let dcd = match self.port.read_carrier_detect() {
            Ok(level) => level,
            Err(error) => return Err(format!("读取串口 {} 的 DCD 状态失败：{error}", self.name)),
        };
        let ri = match self.port.read_ring_indicator() {
            Ok(level) => level,
            Err(error) => return Err(format!("读取串口 {} 的 RI 状态失败：{error}", self.name)),
        };

        Ok(LineBits { cts, dsr, dcd, ri, rts: Some(self.rts) })
    }

    /// 设置 RTS（输出线）电平；成功后才更新内部记录值。
    #[allow(dead_code)] // 契约 API（ARCH §4.2），命令层尚未暴露手动控制 RTS。
    pub fn set_rts(&mut self, level: bool) -> Result<(), String> {
        if let Err(error) = self.port.write_request_to_send(level) {
            return Err(format!("设置串口 {} 的 RTS 失败：{error}", self.name));
        }
        self.rts = level;
        Ok(())
    }

    /// 我们最后一次设置的 RTS 电平。
    #[allow(dead_code)] // 契约 API（ARCH §4.2），read_lines 已回填同一个值。
    pub fn rts(&self) -> bool {
        self.rts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vid_pid_from_hardware_id() {
        let hwids = vec!["USB\\VID_1A86&PID_7523&REV_0254".to_string()];
        assert_eq!(parse_vid_pid(&hwids), (Some(0x1A86), Some(0x7523)));
    }

    #[test]
    fn parses_com_name_from_friendly_name() {
        assert_eq!(
            com_name_from_text("USB-SERIAL CH340 (COM3)").as_deref(),
            Some("COM3")
        );
        assert_eq!(com_name_from_text("USB Serial Port (COM10)").as_deref(), Some("COM10"));
        assert_eq!(com_name_from_text("COM1").as_deref(), Some("COM1"));
        assert_eq!(com_name_from_text("no port here"), None);
    }

    #[test]
    fn parses_multi_string_property() {
        let mut bytes = Vec::new();
        for text in ["USB\\VID_1A86&PID_7523", "USB\\VID_1A86"] {
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            bytes.extend([0, 0]);
        }
        bytes.extend([0, 0]);
        let values = utf16_multi_from_bytes(&bytes);
        assert_eq!(values.len(), 2);
        assert_eq!(values[0], "USB\\VID_1A86&PID_7523");
    }
}
