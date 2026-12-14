//! 安装状态诊断：把驱动能不能工作需要的每一环都查一遍，并给出下一步。

use crate::device::{self, Mode};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
    Info,
}

impl Status {
    pub fn marker(self) -> &'static str {
        match self {
            Status::Ok => "[ OK ]",
            Status::Warn => "[ !! ]",
            Status::Fail => "[ XX ]",
            Status::Info => "[ -- ]",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub title: String,
    pub status: Status,
    pub detail: String,
    pub hint: Option<String>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    pub next_steps: Vec<String>,
}

impl Report {
    fn push(
        &mut self,
        title: &str,
        status: Status,
        detail: impl Into<String>,
        hint: Option<String>,
    ) {
        self.checks.push(Check {
            title: title.to_string(),
            status,
            detail: detail.into(),
            hint,
        });
    }

    pub fn has_failures(&self) -> bool {
        self.checks.iter().any(|c| c.status == Status::Fail)
    }
}

fn read_trim(path: &Path) -> String {
    device::read_trim(path)
}

fn kernel_release(root: &Path) -> String {
    let v = read_trim(&root.join("proc/sys/kernel/osrelease"));
    if v.is_empty() {
        "未知".to_string()
    } else {
        v
    }
}

fn loaded_modules(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join("proc/modules"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().next().map(|s| s.to_string()))
        .collect()
}

fn module_file(root: &Path, kver: &str, name: &str) -> Option<PathBuf> {
    let dirs = [
        "kernel/drivers/net/wireless/aic8800",
        "updates/dkms",
        "updates",
        "extra",
    ];
    let exts = ["ko", "ko.zst", "ko.xz"];
    for d in dirs {
        for e in exts {
            let p = root
                .join("lib/modules")
                .join(kver)
                .join(d)
                .join(format!("{name}.{e}"));
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn kernel_log() -> Option<String> {
    let tries: [(&str, &[&str]); 2] = [
        ("journalctl", &["-k", "-n", "500", "--no-pager"]),
        ("dmesg", &[]),
    ];
    for (prog, args) in tries {
        if let Ok(out) = Command::new(prog).args(args).output() {
            if out.status.success() {
                return Some(String::from_utf8_lossy(&out.stdout).to_string());
            }
        }
    }
    None
}

pub fn run(root: &Path) -> Report {
    let mut r = Report::default();
    let kver = kernel_release(root);
    r.push("内核版本", Status::Info, kver.clone(), None);

    // 1) 内核头文件
    let build = root.join("lib/modules").join(&kver).join("build");
    if build.exists() {
        r.push("内核头文件", Status::Ok, build.display().to_string(), None);
    } else {
        r.push(
            "内核头文件",
            Status::Warn,
            format!("缺少 {}", build.display()),
            Some("编译模块需要它，安装 linux-omarchy-headers".to_string()),
        );
    }

    // 2) 模块文件
    for name in ["aic8800_fdrv", "aic_load_fw"] {
        match module_file(root, &kver, name) {
            Some(p) => r.push(&format!("模块文件 {name}"), Status::Ok, p.display().to_string(), None),
            None => r.push(
                &format!("模块文件 {name}"),
                Status::Fail,
                "没有找到 .ko".to_string(),
                Some("运行离线包里的 install.sh 安装驱动".to_string()),
            ),
        }
    }

    // 3) 模块是否已加载
    let loaded = loaded_modules(root);
    for name in ["aic8800_fdrv", "aic_load_fw"] {
        if loaded.iter().any(|m| m == name) {
            r.push(
                &format!("模块已加载 {name}"),
                Status::Ok,
                "出现在 /proc/modules".to_string(),
                None,
            );
        } else {
            r.push(
                &format!("模块已加载 {name}"),
                Status::Warn,
                "未加载".to_string(),
                Some(format!("sudo modprobe {name}")),
            );
            r.next_steps.push(format!("sudo modprobe {name}"));
        }
    }

    // 4) 固件
    let fwdir = root.join("lib/firmware/aic8800DC");
    if fwdir.is_dir() {
        let mut files: Vec<String> = fs::read_dir(&fwdir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        let has_fmac = files.iter().any(|f| f.starts_with("fmacfw"));
        let has_lmac = files.iter().any(|f| f.starts_with("lmacfw"));
        if has_fmac && has_lmac {
            r.push(
                "固件 /lib/firmware/aic8800DC",
                Status::Ok,
                format!("{} 个文件，fmacfw 与 lmacfw 都在", files.len()),
                None,
            );
        } else {
            r.push(
                "固件 /lib/firmware/aic8800DC",
                Status::Warn,
                format!("{} 个文件，但缺少 fmacfw 或 lmacfw", files.len()),
                Some("重新安装固件目录".to_string()),
            );
        }
    } else {
        r.push(
            "固件 /lib/firmware/aic8800DC",
            Status::Fail,
            "目录不存在".to_string(),
            Some("驱动加载固件时需要它".to_string()),
        );
    }

    // 5) udev 规则
    let mut found_rule = false;
    if let Ok(rd) = fs::read_dir(root.join("etc/udev/rules.d")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".rules") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(e.path()) {
                if text.contains("a69c") && (text.contains("eject") || text.contains("aic")) {
                    found_rule = true;
                    break;
                }
            }
        }
    }
    if found_rule {
        r.push("udev 规则", Status::Ok, "已找到针对 a69c 的模式切换规则", None);
    } else {
        r.push(
            "udev 规则",
            Status::Warn,
            "没有找到针对 a69c 的模式切换规则".to_string(),
            Some("没有它的话，每次插入都要手动执行 mox-wlan switch".to_string()),
        );
    }

    // 6) USB 设备状态
    let devices = device::scan(root);
    if devices.is_empty() {
        r.push(
            "USB 设备",
            Status::Fail,
            "没有检测到 AIC8800 系列设备".to_string(),
            Some("确认网卡已插入，或换一个 USB 口".to_string()),
        );
    } else {
        for d in &devices {
            let title = format!("USB 设备 {}", d.id());
            match d.mode {
                Mode::MassStorage => {
                    r.push(
                        &title,
                        Status::Fail,
                        format!("处于 {}", d.mode.label()),
                        Some("运行 sudo mox-wlan switch 弹出它".to_string()),
                    );
                    r.next_steps.push("sudo mox-wlan switch".to_string());
                }
                Mode::BootRom => {
                    r.push(
                        &title,
                        Status::Warn,
                        format!("处于 {}", d.mode.label()),
                        Some("加载 aic_load_fw 灌入固件".to_string()),
                    );
                    r.next_steps.push("sudo modprobe aic_load_fw".to_string());
                }
                Mode::Wifi => {
                    if d.bound_to_fdrv() {
                        r.push(&title, Status::Ok, "WiFi 模式，已绑定 aic8800_fdrv", None);
                    } else {
                        r.push(
                            &title,
                            Status::Warn,
                            "WiFi 模式，但没有任何接口绑定驱动".to_string(),
                            Some("sudo modprobe aic8800_fdrv".to_string()),
                        );
                        r.next_steps.push("sudo modprobe aic8800_fdrv".to_string());
                    }
                }
                Mode::Unknown => {
                    r.push(&title, Status::Warn, "不在已知设备表中", None);
                }
            }
        }
    }

    // 7) 无线接口
    let mut ifaces: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(root.join("sys/class/net")) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.join("wireless").is_dir() || p.join("phy80211").exists() {
                let drv = fs::read_link(p.join("device/driver"))
                    .ok()
                    .and_then(|t| t.file_name().map(|n| n.to_string_lossy().to_string()))
                    .unwrap_or_else(|| "未知".to_string());
                ifaces.push(format!("{name} (驱动 {drv})"));
            }
        }
    }
    ifaces.sort();
    if ifaces.is_empty() {
        r.push(
            "无线接口",
            Status::Warn,
            "没有发现无线接口".to_string(),
            Some("驱动绑定成功后会多出 wlanX".to_string()),
        );
    } else {
        r.push("无线接口", Status::Ok, ifaces.join(", "), None);
    }

    // 8) rfkill
    let mut blocked: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(root.join("sys/class/rfkill")) {
        for e in rd.flatten() {
            let p = e.path();
            let soft = read_trim(&p.join("soft"));
            let hard = read_trim(&p.join("hard"));
            if soft == "1" || hard == "1" {
                let name = read_trim(&p.join("name"));
                blocked.push(format!("{name} (soft={soft} hard={hard})"));
            }
        }
    }
    if blocked.is_empty() {
        r.push("rfkill", Status::Ok, "没有被屏蔽的无线设备", None);
    } else {
        r.push(
            "rfkill",
            Status::Warn,
            blocked.join(", "),
            Some("sudo rfkill unblock wifi".to_string()),
        );
        r.next_steps.push("sudo rfkill unblock wifi".to_string());
    }

    // 9) 内核日志
    match kernel_log() {
        Some(text) => {
            let lines: Vec<&str> = text
                .lines()
                .filter(|l| {
                    let l = l.to_lowercase();
                    l.contains("aic") || l.contains("8800")
                })
                .collect();
            if lines.is_empty() {
                r.push("内核日志", Status::Info, "没有 aic/8800 相关记录", None);
            } else {
                let tail: Vec<String> = lines
                    .iter()
                    .rev()
                    .take(12)
                    .rev()
                    .map(|s| s.trim().to_string())
                    .collect();
                r.push("内核日志", Status::Info, tail.join("\n"), None);
            }
        }
        None => r.push(
            "内核日志",
            Status::Info,
            "无法读取（journalctl 和 dmesg 都不可用）".to_string(),
            None,
        ),
    }

    r
}

pub fn render(report: &Report) -> String {
    let mut out = String::new();
    out.push_str("AIC8800DC 驱动状态检查\n");
    out.push_str("========================\n");
    for c in &report.checks {
        out.push_str(&format!("{} {}\n", c.status.marker(), c.title));
        for line in c.detail.lines() {
            out.push_str(&format!("       {line}\n"));
        }
        if let Some(h) = &c.hint {
            out.push_str(&format!("       建议: {h}\n"));
        }
    }

    let mut steps: Vec<String> = Vec::new();
    for s in &report.next_steps {
        if !steps.contains(s) {
            steps.push(s.clone());
        }
    }
    out.push('\n');
    if steps.is_empty() {
        out.push_str("没有需要处理的问题。\n");
    } else {
        out.push_str("下一步:\n");
        for s in steps {
            out.push_str(&format!("  {s}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("mox-wlan-doctor-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn reports_missing_everything() {
        let root = temp_root("empty");
        write(&root.join("proc/sys/kernel/osrelease"), "7.2.15-1-omarchy\n");
        let report = run(&root);
        assert!(report.has_failures());
        let titles: Vec<&str> = report.checks.iter().map(|c| c.title.as_str()).collect();
        assert!(titles.iter().any(|t| t.contains("模块文件 aic8800_fdrv")));
        assert!(titles.iter().any(|t| t.contains("固件")));
        assert!(titles.iter().any(|t| t.contains("USB 设备")));
    }

    #[test]
    fn reports_healthy_install() {
        let root = temp_root("healthy");
        write(&root.join("proc/sys/kernel/osrelease"), "7.2.15-1-omarchy\n");
        write(
            &root.join("proc/modules"),
            "aic8800_fdrv 536576 0 - Live 0\naic_load_fw 69632 1 aic8800_fdrv Live 0\n",
        );
        let moddir = root.join("lib/modules/7.2.15-1-omarchy/kernel/drivers/net/wireless/aic8800");
        write(&moddir.join("aic8800_fdrv.ko"), "");
        write(&moddir.join("aic_load_fw.ko"), "");
        fs::create_dir_all(root.join("lib/modules/7.2.15-1-omarchy/build")).unwrap();
        let fw = root.join("lib/firmware/aic8800DC");
        write(&fw.join("fmacfw_patch_8800dc.bin"), "");
        write(&fw.join("lmacfw_rf_patch_8800dc.bin"), "");
        write(
            &root.join("etc/udev/rules.d/aic.rules"),
            "KERNEL==\"sd*\", ATTRS{idVendor}==\"a69c\", RUN+=\"/usr/bin/eject /dev/%k\"\n",
        );
        let dev = root.join("sys/bus/usb/devices/1-2");
        write(&dev.join("idVendor"), "a69c");
        write(&dev.join("idProduct"), "88dc");
        write(&root.join("sys/class/net/wlan0/wireless/.keep"), "");

        let report = run(&root);
        assert!(!report.has_failures());
        let ok: Vec<&str> = report
            .checks
            .iter()
            .filter(|c| c.status == Status::Ok)
            .map(|c| c.title.as_str())
            .collect();
        assert!(ok.iter().any(|t| t.contains("模块文件 aic8800_fdrv")));
        assert!(ok.iter().any(|t| t.contains("固件")));
        assert!(ok.iter().any(|t| t.contains("udev")));
        assert!(ok.iter().any(|t| t.contains("无线接口")));
    }
}
