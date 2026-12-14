//! mox-wlan: AIC8800DC USB WiFi 驱动配套工具。
//!
//! 不带参数直接运行会进入终端界面（TUI）。其余子命令都是一次性执行的：
//!   detect  扫描 USB 总线，报告 AIC8800 系列网卡当前处于哪种模式
//!   switch  弹出处于 USB 存储模式的网卡，触发它重新枚举为 WiFi 模式
//!   eject   弹出指定块设备节点（给 udev 规则用）
//!   doctor  检查驱动、固件、内核模块与无线接口状态，并给出下一步建议
//!
//! 所有读取系统状态的函数都接受一个 root 路径参数，默认是 "/"，这样既能
//! 在真实系统上工作，也能在测试里用假的 sysfs 目录树验证。

mod device;
mod doctor;
mod switch;
mod tui;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Opts {
    root: PathBuf,
    json: bool,
    once: bool,
    wait_secs: u64,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Opts, String> {
        let mut opts = Opts {
            root: PathBuf::from("/"),
            json: false,
            once: false,
            wait_secs: 10,
        };
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--json" => opts.json = true,
                "--once" => opts.once = true,
                "--root" => {
                    i += 1;
                    let v = args.get(i).ok_or("--root 需要一个目录参数")?;
                    opts.root = PathBuf::from(v);
                }
                "--wait" => {
                    i += 1;
                    let v = args.get(i).ok_or("--wait 需要一个秒数参数")?;
                    opts.wait_secs = v
                        .parse()
                        .map_err(|_| format!("无法解析 --wait 的值: {v}"))?;
                }
                other => return Err(format!("未知选项: {other}")),
            }
            i += 1;
        }
        Ok(opts)
    }
}

fn usage() -> String {
    [
        format!("mox-wlan {VERSION} - AIC8800DC USB WiFi 驱动配套工具"),
        String::new(),
        "用法: mox-wlan [命令] [选项]".to_string(),
        String::new(),
        "终端界面请用 mox-wlan-ui（shell 实现）。".to_string(),
        String::new(),
        "命令:".to_string(),
        "  tui      纯 Rust 的终端界面（备用，功能与 mox-wlan-ui 相同）".to_string(),
        "  detect   扫描 USB 总线，列出 AIC8800 系列设备及其模式".to_string(),
        "  switch   弹出处于 USB 存储模式的网卡，使其重新枚举为 WiFi 模式".to_string(),
        "  eject    弹出指定的块设备节点（给 udev 规则用，不等待重新枚举）".to_string(),
        "  doctor   检查驱动安装状态并给出下一步建议".to_string(),
        "  version  显示版本号".to_string(),
        String::new(),
        "选项:".to_string(),
        "  --root <目录>   把该目录当作文件系统根（调试用，默认 /）".to_string(),
        "  --json          detect 以 JSON 输出".to_string(),
        "  --once          tui 只渲染一帧就退出（不进入交互）".to_string(),
        "  --wait <秒>     switch 等待重新枚举的最长时间（默认 10）".to_string(),
    ]
    .join("\n")
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        println!("{}", usage());
        return ExitCode::from(2);
    }
    let cmd = args.remove(0);
    if matches!(cmd.as_str(), "help" | "--help" | "-h") {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    if matches!(cmd.as_str(), "version" | "--version" | "-V") {
        println!("mox-wlan {VERSION}");
        return ExitCode::SUCCESS;
    }
    if cmd == "eject" {
        return cmd_eject(&args);
    }

    let opts = match Opts::parse(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("错误: {e}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };

    match cmd.as_str() {
        "detect" => cmd_detect(&opts),
        "switch" => cmd_switch(&opts),
        "doctor" => cmd_doctor(&opts),
        "tui" => tui::run(&opts.root, opts.once),
        other => {
            eprintln!("未知命令: {other}\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}

fn cmd_detect(opts: &Opts) -> ExitCode {
    let devices = device::scan(&opts.root);
    if opts.json {
        println!("{}", device::to_json(&devices));
    } else {
        print!("{}", device::render(&devices));
    }
    if devices.is_empty() {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn cmd_switch(opts: &Opts) -> ExitCode {
    if opts.root != PathBuf::from("/") {
        eprintln!("错误: switch 要操作真实系统，不能配合 --root 使用。");
        return ExitCode::from(2);
    }
    let report = switch::run(&opts.root, opts.wait_secs);
    print!("{}", switch::render(&report));
    if report.switched() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn cmd_eject(args: &[String]) -> ExitCode {
    let Some(node) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("用法: mox-wlan eject <设备节点，例如 /dev/sr0>");
        return ExitCode::from(2);
    };
    match switch::eject_node(Path::new(node)) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("弹出 {node} 失败: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_doctor(opts: &Opts) -> ExitCode {
    let report = doctor::run(&opts.root);
    print!("{}", doctor::render(&report));
    if report.has_failures() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
