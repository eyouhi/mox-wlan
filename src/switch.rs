//! USB 模式切换：把处于大容量存储模式的网卡弹出，让它重新枚举成 WiFi。
//!
//! 优先用 SG_IO 直接发 SCSI START STOP UNIT（不依赖外部命令），失败时
//! 依次退回 eject 和 usb_modeswitch。

use crate::device::{self, Mode, UsbDevice};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

pub struct Attempt {
    pub method: String,
    pub result: Result<String, String>,
}

pub struct SwitchReport {
    pub before: Option<UsbDevice>,
    pub attempts: Vec<Attempt>,
    pub after: Option<UsbDevice>,
    pub notes: Vec<String>,
}

impl SwitchReport {
    pub fn switched(&self) -> bool {
        match (&self.before, &self.after) {
            (Some(b), Some(a)) => b.mode != a.mode || b.product != a.product,
            _ => false,
        }
    }
}

pub fn run(root: &Path, wait_secs: u64) -> SwitchReport {
    let mut report = SwitchReport {
        before: None,
        attempts: Vec::new(),
        after: None,
        notes: Vec::new(),
    };

    let devices = device::scan(root);
    let Some(dev) = devices.iter().find(|d| d.mode == Mode::MassStorage).cloned() else {
        match devices.first() {
            Some(other) => {
                report.notes.push(format!(
                    "设备 {} 已经是 {}，不需要切换。",
                    other.id(),
                    other.mode.label()
                ));
                report.before = Some(other.clone());
                report.after = Some(other.clone());
            }
            None => report
                .notes
                .push("没有检测到 AIC8800 系列 USB 设备，请确认网卡已插入。".to_string()),
        }
        return report;
    };

    report.before = Some(dev.clone());
    if !is_root() {
        report
            .notes
            .push("提示: 当前不是 root，弹出操作可能被拒绝，建议用 sudo 运行。".to_string());
    }
    if dev.block_devices.is_empty() {
        report
            .notes
            .push("提示: 没有找到对应的块设备节点，将直接尝试 usb_modeswitch。".to_string());
    }

    for name in &dev.block_devices {
        let node = PathBuf::from("/dev").join(name);
        match scsi_eject(&node) {
            Ok(()) => {
                report.attempts.push(Attempt {
                    method: format!("SG_IO 弹出 {}", node.display()),
                    result: Ok("已发送 START STOP UNIT".to_string()),
                });
                break;
            }
            Err(e) => report.attempts.push(Attempt {
                method: format!("SG_IO 弹出 {}", node.display()),
                result: Err(e),
            }),
        }
    }

    if !report.attempts.iter().any(|a| a.result.is_ok()) {
        if let Some(name) = dev.block_devices.first() {
            let node = format!("/dev/{name}");
            report.attempts.push(Attempt {
                method: format!("eject {node}"),
                result: run_cmd("eject", &[&node]),
            });
        }
    }

    if !report.attempts.iter().any(|a| a.result.is_ok()) {
        let vid = format!("0x{:04x}", dev.vendor);
        let pid = format!("0x{:04x}", dev.product);
        report.attempts.push(Attempt {
            method: format!("usb_modeswitch -v {vid} -p {pid} -K"),
            result: run_cmd("usb_modeswitch", &["-v", &vid, "-p", &pid, "-K"]),
        });
    }

    let deadline = Instant::now() + Duration::from_secs(wait_secs);
    loop {
        thread::sleep(Duration::from_millis(400));
        let now = device::scan(root);
        if let Some(d) = now.iter().find(|d| d.mode != Mode::MassStorage) {
            report.after = Some(d.clone());
            break;
        }
        if Instant::now() >= deadline {
            report.after = now.into_iter().find(|d| d.name == dev.name);
            if report.after.is_none() {
                report
                    .notes
                    .push("等待超时，设备已不在总线上，请重新插拔。".to_string());
            }
            break;
        }
    }

    report
}

pub fn render(report: &SwitchReport) -> String {
    let mut out = String::new();
    match &report.before {
        Some(d) => out.push_str(&format!("当前设备: {} {}\n", d.id(), d.mode.label())),
        None => out.push_str("当前设备: (无)\n"),
    }
    for n in &report.notes {
        out.push_str(&format!("{n}\n"));
    }
    for a in &report.attempts {
        match &a.result {
            Ok(msg) => out.push_str(&format!("  {} -> 成功: {msg}\n", a.method)),
            Err(e) => out.push_str(&format!("  {} -> 失败: {e}\n", a.method)),
        }
    }
    match &report.after {
        Some(d) => out.push_str(&format!("切换后设备: {} {}\n", d.id(), d.mode.label())),
        None => out.push_str("切换后设备: (未检测到)\n"),
    }
    if report.switched() {
        out.push_str("\n模式切换完成。\n");
    } else {
        out.push_str("\n模式没有发生变化。\n");
    }
    out
}

/// 只弹出指定节点，不扫描也不等待重新枚举，给 udev 规则用。
pub fn eject_node(node: &Path) -> Result<String, String> {
    match scsi_eject(node) {
        Ok(()) => Ok(format!("已通过 SG_IO 弹出 {}", node.display())),
        Err(sg) => match run_cmd("eject", &[&node.to_string_lossy()]) {
            Ok(_) => Ok(format!("已通过 eject 弹出 {}", node.display())),
            Err(e) => Err(format!("SG_IO: {sg}; eject: {e}")),
        },
    }
}

fn run_cmd(prog: &str, args: &[&str]) -> Result<String, String> {
    match Command::new(prog).args(args).output() {
        Ok(out) if out.status.success() => {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(e) => Err(format!("无法执行 {prog}: {e}")),
    }
}

#[cfg(unix)]
fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").map(|m| m.uid() == 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

/// 通过 SG_IO 向块设备发送 SCSI START STOP UNIT（LoEj=1, Start=0），也就是
/// 弹出虚拟光驱。结构体布局必须和内核的 struct sg_io_hdr 完全一致。
#[cfg(target_os = "linux")]
fn scsi_eject(node: &Path) -> Result<(), String> {
    use std::ffi::{c_int, c_ulong, c_void};
    use std::fs::OpenOptions;
    use std::os::fd::AsRawFd;

    #[repr(C)]
    struct SgIoHdr {
        interface_id: c_int,
        dxfer_direction: c_int,
        cmd_len: u8,
        mx_sb_len: u8,
        iovec_count: u16,
        dxfer_len: u32,
        dxferp: *mut c_void,
        cmdp: *mut u8,
        sbp: *mut u8,
        timeout: u32,
        flags: u32,
        pack_id: c_int,
        usr_ptr: *mut c_void,
        status: u8,
        masked_status: u8,
        msg_status: u8,
        sb_len_wr: u8,
        host_status: u16,
        driver_status: u16,
        resid: c_int,
        duration: u32,
        info: u32,
    }

    const SG_IO: c_ulong = 0x2285;
    const SG_DXFER_NONE: c_int = -1;
    const SG_INTERFACE_ID: c_int = 0x53; // 'S'

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)
        .map_err(|e| format!("打开 {} 失败: {e}", node.display()))?;

    let mut cdb: [u8; 6] = [0x1b, 0x00, 0x00, 0x00, 0x02, 0x00];
    let mut hdr = SgIoHdr {
        interface_id: SG_INTERFACE_ID,
        dxfer_direction: SG_DXFER_NONE,
        cmd_len: cdb.len() as u8,
        mx_sb_len: 0,
        iovec_count: 0,
        dxfer_len: 0,
        dxferp: std::ptr::null_mut(),
        cmdp: cdb.as_mut_ptr(),
        sbp: std::ptr::null_mut(),
        timeout: 5000,
        flags: 0,
        pack_id: 0,
        usr_ptr: std::ptr::null_mut(),
        status: 0,
        masked_status: 0,
        msg_status: 0,
        sb_len_wr: 0,
        host_status: 0,
        driver_status: 0,
        resid: 0,
        duration: 0,
        info: 0,
    };

    let rc = unsafe { ioctl(file.as_raw_fd(), SG_IO, &mut hdr as *mut SgIoHdr) };
    if rc < 0 {
        return Err(format!("ioctl SG_IO 失败: {}", std::io::Error::last_os_error()));
    }
    if hdr.status != 0 || hdr.driver_status != 0 {
        return Err(format!(
            "SCSI 返回 status=0x{:02x} driver_status=0x{:04x}",
            hdr.status, hdr.driver_status
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn scsi_eject(_node: &Path) -> Result<(), String> {
    Err("SG_IO 弹出只在 Linux 上可用".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_switch_without_device() {
        let root = std::env::temp_dir().join("mox-wlan-test-switch-empty");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let report = run(&root, 0);
        assert!(!report.switched());
        assert!(report.before.is_none());
    }
}
