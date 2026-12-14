//! USB 设备发现与模式判定。
//!
//! 所有函数都接受一个 root 路径（真实系统上是 "/"，测试里是临时目录），
//! 因此可以脱离真实 sysfs 做单元测试。

use std::fs;
use std::path::{Path, PathBuf};

/// 网卡当前所处的 USB 模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 虚拟光驱 / 大容量存储：必须先弹出，芯片才会重新枚举成 WiFi。
    MassStorage,
    /// BootROM：等待 aic_load_fw 灌入固件。
    BootRom,
    /// 正常 WiFi 模式：应由 aic8800_fdrv 接管。
    Wifi,
    /// 不在已知 ID 表里。
    Unknown,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::MassStorage => "mass-storage",
            Mode::BootRom => "bootrom",
            Mode::Wifi => "wifi",
            Mode::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::MassStorage => "USB 存储模式（需要弹出）",
            Mode::BootRom => "BootROM 模式（等待灌固件）",
            Mode::Wifi => "WiFi 模式",
            Mode::Unknown => "未知模式",
        }
    }
}

/// 一条已知的 VID:PID 记录。
#[derive(Debug, Clone, Copy)]
pub struct KnownId {
    pub vendor: u16,
    pub product: u16,
    pub chip: &'static str,
    pub mode: Mode,
}

const AIC: u16 = 0xa69c;
const UGREEN: u16 = 0x368b;
const TENDA: u16 = 0x2604;
const TPLINK: u16 = 0x2357;
const TP2: u16 = 0x3625;
const MERCUSYS: u16 = 0x2c4e;

/// 已知 ID 表，来源是 Kiborgik/aic8800dc-linux-patched 的设备表与 README。
pub static KNOWN_IDS: &[KnownId] = &[
    // AICSemi 原厂：USB 大容量存储模式，弹出后才会重新枚举
    KnownId { vendor: AIC, product: 0x5721, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5722, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5723, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5724, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5725, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5726, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x5727, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x572a, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x572c, chip: "8800DC/DW", mode: Mode::MassStorage },
    KnownId { vendor: AIC, product: 0x572f, chip: "8800DC/DW", mode: Mode::MassStorage },
    // BootROM：由 aic_load_fw 灌入固件
    KnownId { vendor: AIC, product: 0x8800, chip: "AIC8800", mode: Mode::BootRom },
    KnownId { vendor: AIC, product: 0x8801, chip: "AIC8801", mode: Mode::BootRom },
    // WiFi 模式
    KnownId { vendor: AIC, product: 0x88dc, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: AIC, product: 0x88dd, chip: "8800DW", mode: Mode::Wifi },
    KnownId { vendor: AIC, product: 0x88de, chip: "8800DW", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88de, chip: "8800DW", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88df, chip: "8800DW", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88e0, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88e1, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88e2, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88e3, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: UGREEN, product: 0x88e5, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: TENDA, product: 0x0013, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: TENDA, product: 0x0014, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: TPLINK, product: 0x0147, chip: "8800DW", mode: Mode::Wifi },
    KnownId { vendor: MERCUSYS, product: 0x0114, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: MERCUSYS, product: 0x0126, chip: "8800DC", mode: Mode::Wifi },
    KnownId { vendor: TP2, product: 0x0110, chip: "8800DC", mode: Mode::Wifi },
];

pub fn lookup(vendor: u16, product: u16) -> Option<&'static KnownId> {
    KNOWN_IDS
        .iter()
        .find(|k| k.vendor == vendor && k.product == product)
}

/// 这些厂商 ID 都可能是 AIC8800 系列芯片的贴牌网卡。
pub fn is_aic_family(vendor: u16) -> bool {
    matches!(vendor, AIC | UGREEN | TENDA | TPLINK | TP2 | MERCUSYS)
}

#[derive(Debug, Clone)]
pub struct Interface {
    pub name: String,
    pub class: String,
    pub driver: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UsbDevice {
    pub name: String,
    pub path: PathBuf,
    pub vendor: u16,
    pub product: u16,
    pub product_str: String,
    pub manufacturer: String,
    pub serial: String,
    pub speed: String,
    pub interfaces: Vec<Interface>,
    pub block_devices: Vec<String>,
    pub chip: &'static str,
    pub mode: Mode,
}

impl UsbDevice {
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.product)
    }

    /// 是否有接口已经绑定到 aic8800_fdrv。
    pub fn bound_to_fdrv(&self) -> bool {
        self.interfaces
            .iter()
            .any(|i| i.driver.as_deref() == Some("aic8800_fdrv"))
    }
}

pub fn read_trim(path: &Path) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn read_hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(&read_trim(path), 16).ok()
}

/// 判断 /sys/bus/usb/devices 下的条目是不是设备目录（1-2、1-2.3 这种），
/// 而不是接口目录（1-2:1.0）或根集线器（usb1）。
fn is_device_dir(name: &str) -> bool {
    if name.contains(':') {
        return false;
    }
    let mut parts = name.split('-');
    let Some(bus) = parts.next() else {
        return false;
    };
    if bus.is_empty() || !bus.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let Some(rest) = parts.next() else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// 在设备目录树里找块设备（虚拟光驱或磁盘），返回 /dev 下的节点名。
///
/// sysfs 里接口、驱动等条目是符号链接，这里只递归真实目录，避免沿着
/// 链接跑到别的子系统里去。
fn find_block_devices(dev_path: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![(dev_path.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if name == "block" {
                if let Ok(blocks) = fs::read_dir(&p) {
                    for b in blocks.flatten() {
                        found.push(b.file_name().to_string_lossy().to_string());
                    }
                }
                continue;
            }
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            stack.push((p, depth + 1));
        }
    }
    found.sort();
    found.dedup();
    found
}

fn collect_interfaces(base: &Path, dev_name: &str) -> Vec<Interface> {
    let prefix = format!("{dev_name}:");
    let Ok(entries) = fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) {
            continue;
        }
        let p = e.path();
        let class = read_trim(&p.join("bInterfaceClass"));
        let driver = fs::read_link(p.join("driver"))
            .ok()
            .and_then(|t| t.file_name().map(|n| n.to_string_lossy().to_string()));
        out.push(Interface {
            name,
            class,
            driver,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 扫描 USB 总线，返回所有 AIC8800 系列设备。
pub fn scan(root: &Path) -> Vec<UsbDevice> {
    let base = root.join("sys/bus/usb/devices");
    let Ok(entries) = fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_device_dir(n))
        .collect();
    names.sort();

    let mut out = Vec::new();
    for name in names {
        let path = base.join(&name);
        let Some(vendor) = read_hex(&path.join("idVendor")) else {
            continue;
        };
        let Some(product) = read_hex(&path.join("idProduct")) else {
            continue;
        };
        if !is_aic_family(vendor) {
            continue;
        }
        let known = lookup(vendor, product);
        out.push(UsbDevice {
            interfaces: collect_interfaces(&base, &name),
            block_devices: find_block_devices(&path),
            product_str: read_trim(&path.join("product")),
            manufacturer: read_trim(&path.join("manufacturer")),
            serial: read_trim(&path.join("serial")),
            speed: read_trim(&path.join("speed")),
            chip: known.map(|k| k.chip).unwrap_or("未知"),
            mode: known.map(|k| k.mode).unwrap_or(Mode::Unknown),
            name,
            path,
            vendor,
            product,
        });
    }
    out
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

/// 人类可读的输出。
pub fn render(devices: &[UsbDevice]) -> String {
    if devices.is_empty() {
        return "没有检测到 AIC8800 系列 USB 设备。\n".to_string();
    }
    let mut out = String::new();
    out.push_str(&format!("检测到 {} 个 AIC8800 系列设备:\n", devices.len()));
    for (i, d) in devices.iter().enumerate() {
        out.push_str(&format!("\n[{}] {}  {}\n", i + 1, d.id(), d.mode.label()));
        out.push_str(&format!("    芯片    : {}\n", d.chip));
        out.push_str(&format!("    模式    : {}\n", d.mode.as_str()));
        out.push_str(&format!("    名称    : {}\n", or_dash(&d.product_str)));
        out.push_str(&format!("    厂商    : {}\n", or_dash(&d.manufacturer)));
        out.push_str(&format!("    序列号  : {}\n", or_dash(&d.serial)));
        out.push_str(&format!("    速率    : {}\n", or_dash(&d.speed)));
        out.push_str(&format!("    sysfs   : {}\n", d.path.display()));
        if d.interfaces.is_empty() {
            out.push_str("    接口    : (无)\n");
        } else {
            for itf in &d.interfaces {
                out.push_str(&format!(
                    "    接口    : {}  class={}  驱动={}\n",
                    itf.name,
                    or_dash(&itf.class),
                    itf.driver.as_deref().unwrap_or("(未绑定)")
                ));
            }
        }
        if d.block_devices.is_empty() {
            out.push_str("    块设备  : (无)\n");
        } else {
            out.push_str(&format!("    块设备  : {}\n", d.block_devices.join(", ")));
        }
    }
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 机器可读的输出，供脚本使用。
pub fn to_json(devices: &[UsbDevice]) -> String {
    let items: Vec<String> = devices
        .iter()
        .map(|d| {
            let ifaces: Vec<String> = d
                .interfaces
                .iter()
                .map(|i| {
                    let drv = match &i.driver {
                        Some(dr) => format!("\"{}\"", json_escape(dr)),
                        None => "null".to_string(),
                    };
                    format!(
                        "{{\"name\":\"{}\",\"class\":\"{}\",\"driver\":{}}}",
                        json_escape(&i.name),
                        json_escape(&i.class),
                        drv
                    )
                })
                .collect();
            let blocks: Vec<String> = d
                .block_devices
                .iter()
                .map(|b| format!("\"{}\"", json_escape(b)))
                .collect();
            format!(
                "{{\"vendor\":\"{:04x}\",\"product\":\"{:04x}\",\"chip\":\"{}\",\"mode\":\"{}\",\"name\":\"{}\",\"product_name\":\"{}\",\"manufacturer\":\"{}\",\"serial\":\"{}\",\"speed\":\"{}\",\"sysfs\":\"{}\",\"interfaces\":[{}],\"block_devices\":[{}]}}",
                d.vendor,
                d.product,
                json_escape(d.chip),
                d.mode.as_str(),
                json_escape(&d.name),
                json_escape(&d.product_str),
                json_escape(&d.manufacturer),
                json_escape(&d.serial),
                json_escape(&d.speed),
                json_escape(&d.path.display().to_string()),
                ifaces.join(","),
                blocks.join(",")
            )
        })
        .collect();
    format!("{{\"devices\":[{}]}}", items.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("mox-wlan-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn make_device(root: &Path, name: &str, vid: &str, pid: &str) {
        let dir = root.join("sys/bus/usb/devices").join(name);
        write(&dir.join("idVendor"), vid);
        write(&dir.join("idProduct"), pid);
        write(&dir.join("product"), "AIC8800DC");
        write(&dir.join("manufacturer"), "iGrentech");
        write(&dir.join("serial"), "20220127");
        write(&dir.join("speed"), "480");
    }

    #[test]
    fn classifies_known_ids() {
        assert_eq!(lookup(0xa69c, 0x88dc).unwrap().mode, Mode::Wifi);
        assert_eq!(lookup(0xa69c, 0x88dc).unwrap().chip, "8800DC");
        assert_eq!(lookup(0xa69c, 0x5722).unwrap().mode, Mode::MassStorage);
        assert_eq!(lookup(0xa69c, 0x8800).unwrap().mode, Mode::BootRom);
        assert!(lookup(0x1234, 0x5678).is_none());
    }

    #[test]
    fn recognises_device_dir_names() {
        assert!(is_device_dir("1-2"));
        assert!(is_device_dir("1-2.3"));
        assert!(!is_device_dir("1-2:1.0"));
        assert!(!is_device_dir("usb1"));
        assert!(!is_device_dir("1"));
    }

    #[test]
    fn scans_wifi_device() {
        let root = temp_root("scan-wifi");
        make_device(&root, "1-2", "a69c", "88dc");

        let devices = scan(&root);
        assert_eq!(devices.len(), 1);
        let d = &devices[0];
        assert_eq!(d.id(), "a69c:88dc");
        assert_eq!(d.mode, Mode::Wifi);
        assert_eq!(d.chip, "8800DC");
        assert_eq!(d.product_str, "AIC8800DC");
        assert_eq!(d.serial, "20220127");
        assert!(d.interfaces.is_empty());
        assert!(!d.bound_to_fdrv());
    }

    // 接口目录名带冒号（1-2:1.0），Windows 文件系统不允许，只能在类 Unix 上测。
    #[cfg(unix)]
    #[test]
    fn reads_interface_and_driver() {
        let root = temp_root("scan-iface");
        make_device(&root, "1-2", "a69c", "88dc");
        let iface = root.join("sys/bus/usb/devices/1-2:1.0");
        write(&iface.join("bInterfaceClass"), "ff");
        let fake_driver = root.join("fake-driver");
        fs::create_dir_all(&fake_driver).unwrap();
        std::os::unix::fs::symlink(&fake_driver, iface.join("driver")).unwrap();

        let devices = scan(&root);
        assert_eq!(devices.len(), 1);
        let d = &devices[0];
        assert_eq!(d.interfaces.len(), 1);
        assert_eq!(d.interfaces[0].class, "ff");
        assert_eq!(d.interfaces[0].driver.as_deref(), Some("fake-driver"));
    }

    #[test]
    fn skips_other_vendors() {
        let root = temp_root("scan-other");
        make_device(&root, "1-2", "1d6b", "0002");
        make_device(&root, "1-3", "8087", "0032");
        assert!(scan(&root).is_empty());
    }

    #[test]
    fn finds_block_devices_of_storage_mode() {
        let root = temp_root("scan-msc");
        make_device(&root, "1-2", "a69c", "5722");
        let block = root
            .join("sys/bus/usb/devices/1-2")
            .join("host4/target4/4/block/sr0");
        fs::create_dir_all(&block).unwrap();

        let devices = scan(&root);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].mode, Mode::MassStorage);
        assert_eq!(devices[0].block_devices, vec!["sr0".to_string()]);
    }

    #[test]
    fn json_output_is_wellformed() {
        let root = temp_root("json");
        make_device(&root, "1-2", "a69c", "88dc");
        let json = to_json(&scan(&root));
        assert!(json.starts_with("{\"devices\":["));
        assert!(json.contains("\"vendor\":\"a69c\""));
        assert!(json.contains("\"mode\":\"wifi\""));
    }
}
