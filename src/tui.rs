//! 终端界面：把设备状态、诊断结果和内核日志放进一个可刷新的全屏面板。
//!
//! 原始模式用 stty 切换，不直接调 ioctl，因此不需要 unsafe，也不依赖 libc
//! 结构体布局。标准输出不是终端（或传了 --once）时退化成一次性打印。

use crate::device::{self, Mode, UsbDevice};
use crate::doctor::{self, Status};
use crate::switch;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Color {
    Reset,
    Green,
    Yellow,
    Red,
    Cyan,
    Dim,
    Bold,
}

impl Color {
    fn code(self) -> &'static str {
        match self {
            Color::Reset => "",
            Color::Green => "\x1b[32m",
            Color::Yellow => "\x1b[33m",
            Color::Red => "\x1b[31m",
            Color::Cyan => "\x1b[36m",
            Color::Dim => "\x1b[2m",
            Color::Bold => "\x1b[1m",
        }
    }
}

#[derive(Clone)]
struct Line {
    text: String,
    color: Color,
}

impl Line {
    fn plain(text: impl Into<String>) -> Line {
        Line {
            text: text.into(),
            color: Color::Reset,
        }
    }

    fn new(text: impl Into<String>, color: Color) -> Line {
        Line {
            text: text.into(),
            color,
        }
    }
}

/// 中日韩字符在终端里占两列，截断时必须按显示宽度算，否则中文会错位。
fn char_width(c: char) -> usize {
    let u = c as u32;
    let wide = (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u);
    if wide { 2 } else { 1 }
}

fn truncate(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out
}

fn stty(args: &[&str]) -> bool {
    Command::new("stty")
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn term_size() -> (usize, usize) {
    if let Ok(out) = Command::new("stty").arg("size").output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut it = text.split_whitespace();
            if let (Some(r), Some(c)) = (it.next(), it.next()) {
                if let (Ok(r), Ok(c)) = (r.parse::<usize>(), c.parse::<usize>()) {
                    if r > 0 && c > 0 {
                        return (r, c);
                    }
                }
            }
        }
    }
    (24, 80)
}

/// 进入备用屏幕并打开原始模式；退出时（包括 panic 展开）恢复终端。
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Option<TerminalGuard> {
        if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
            return None;
        }
        if !stty(&["raw", "-echo"]) {
            return None;
        }
        print!("\x1b[?1049h\x1b[?25l");
        let _ = io::stdout().flush();
        Some(TerminalGuard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        print!("\x1b[0m\x1b[?25h\x1b[?1049l");
        let _ = io::stdout().flush();
        stty(&["sane"]);
    }
}

fn spawn_key_reader(tx: mpsc::Sender<u8>) {
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut handle = stdin.lock();
        let mut buf = [0u8; 1];
        loop {
            match handle.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    if tx.send(buf[0]).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}

struct App {
    root: PathBuf,
    devices: Vec<UsbDevice>,
    report: Option<doctor::Report>,
    message: String,
    scroll: usize,
}

impl App {
    fn new(root: &Path) -> App {
        let mut app = App {
            root: root.to_path_buf(),
            devices: Vec::new(),
            report: None,
            message: "按 s 切换模式，d 重新诊断，q 退出".to_string(),
            scroll: 0,
        };
        app.refresh_devices();
        app.run_doctor();
        app
    }

    fn refresh_devices(&mut self) {
        self.devices = device::scan(&self.root);
    }

    fn run_doctor(&mut self) {
        self.report = Some(doctor::run(&self.root));
    }

    fn do_switch(&mut self) {
        let report = switch::run(&self.root, 8);
        self.refresh_devices();
        self.message = if report.switched() {
            "模式切换完成".to_string()
        } else {
            "模式没有变化，看看设备面板里的状态".to_string()
        };
    }

    fn header(&self) -> Vec<Line> {
        vec![
            Line::new(
                format!(" mox-wlan {VERSION}   AIC8800DC 驱动控制台"),
                Color::Bold,
            ),
            Line::new(format!(" {}", "-".repeat(64)), Color::Dim),
        ]
    }

    fn footer(&self) -> Vec<Line> {
        vec![
            Line::new(format!(" 提示: {}", self.message), Color::Yellow),
            Line::new(
                " [s] 模式切换  [d] 重新诊断  [r] 刷新  [j/k] 滚动  [q] 退出",
                Color::Dim,
            ),
        ]
    }

    fn body(&self) -> Vec<Line> {
        let mut out = Vec::new();

        out.push(Line::new(" 设备", Color::Cyan));
        if self.devices.is_empty() {
            out.push(Line::new(
                "   (没有检测到 AIC8800 系列设备)",
                Color::Yellow,
            ));
        } else {
            for d in &self.devices {
                let color = match d.mode {
                    Mode::Wifi => Color::Green,
                    Mode::BootRom => Color::Yellow,
                    Mode::MassStorage => Color::Red,
                    Mode::Unknown => Color::Yellow,
                };
                out.push(Line::new(
                    format!("   {}  {}  {}", d.id(), d.chip, d.mode.label()),
                    color,
                ));
                for i in &d.interfaces {
                    out.push(Line::plain(format!(
                        "     接口 {}  class={}  驱动={}",
                        i.name,
                        i.class,
                        i.driver.as_deref().unwrap_or("(未绑定)")
                    )));
                }
                if !d.block_devices.is_empty() {
                    out.push(Line::plain(format!(
                        "     块设备 {}",
                        d.block_devices.join(", ")
                    )));
                }
            }
        }

        out.push(Line::plain(String::new()));
        out.push(Line::new(" 诊断", Color::Cyan));
        match &self.report {
            None => out.push(Line::plain("   (尚未诊断)")),
            Some(r) => {
                for c in &r.checks {
                    let color = match c.status {
                        Status::Ok => Color::Green,
                        Status::Warn => Color::Yellow,
                        Status::Fail => Color::Red,
                        Status::Info => Color::Dim,
                    };
                    out.push(Line::new(
                        format!("   {} {}", c.status.marker(), c.title),
                        color,
                    ));
                    if c.status != Status::Ok && c.status != Status::Info {
                        if let Some(h) = &c.hint {
                            out.push(Line::new(format!("        建议: {h}"), Color::Dim));
                        }
                    }
                }
                if let Some(log) = r.checks.iter().find(|c| c.title == "内核日志") {
                    out.push(Line::plain(String::new()));
                    out.push(Line::new(" 内核日志", Color::Cyan));
                    for l in log.detail.lines() {
                        out.push(Line::new(format!("   {l}"), Color::Dim));
                    }
                }
            }
        }

        out
    }

    fn all_lines(&self) -> Vec<Line> {
        let mut lines = self.header();
        lines.extend(self.body());
        lines.extend(self.footer());
        lines
    }
}

fn print_once(app: &App) {
    for l in app.all_lines() {
        println!("{}", l.text);
    }
}

fn render(app: &App, width: usize, height: usize) {
    let head = app.header();
    let body = app.body();
    let foot = app.footer();

    let body_h = height.saturating_sub(head.len() + foot.len()).max(1);
    let max_scroll = body.len().saturating_sub(body_h);
    let start = app.scroll.min(max_scroll);
    let end = (start + body_h).min(body.len());

    let mut lines: Vec<Line> = Vec::new();
    lines.extend(head);
    lines.extend_from_slice(&body[start..end]);
    lines.extend(foot);

    let mut out = String::new();
    out.push_str("\x1b[H");
    for (i, line) in lines.iter().enumerate() {
        out.push_str(&format!("\x1b[{};1H", i + 1));
        out.push_str(line.color.code());
        out.push_str(&truncate(&line.text, width));
        out.push_str("\x1b[0m\x1b[K");
    }
    out.push_str(&format!("\x1b[{};1H\x1b[J", lines.len() + 1));
    print!("{out}");
    let _ = io::stdout().flush();
}

pub fn run(root: &Path, once: bool) -> ExitCode {
    let mut app = App::new(root);

    let interactive = !once && io::stdout().is_terminal() && io::stdin().is_terminal();
    if !interactive {
        print_once(&app);
        return ExitCode::SUCCESS;
    }
    let Some(_guard) = TerminalGuard::enter() else {
        print_once(&app);
        return ExitCode::SUCCESS;
    };

    let (tx, rx) = mpsc::channel();
    spawn_key_reader(tx);

    loop {
        let (h, w) = term_size();
        render(&app, w, h);

        match rx.recv_timeout(Duration::from_millis(1000)) {
            Ok(b) => match b {
                b'q' | 3 => break,
                b'r' => {
                    app.refresh_devices();
                    app.run_doctor();
                    app.message = "已刷新".to_string();
                }
                b'd' => {
                    app.run_doctor();
                    app.message = "已重新诊断".to_string();
                }
                b's' => app.do_switch(),
                b'j' => app.scroll = app.scroll.saturating_add(1),
                b'k' => app.scroll = app.scroll.saturating_sub(1),
                b'J' => app.scroll = app.scroll.saturating_add(10),
                b'K' => app.scroll = app.scroll.saturating_sub(10),
                b'g' => app.scroll = 0,
                b'G' => app.scroll = usize::MAX,
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => app.refresh_devices(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_by_display_width() {
        assert_eq!(truncate("abc", 10), "abc");
        assert_eq!(truncate("abc", 2), "ab");
        // 中文占两列
        assert_eq!(truncate("中文", 4), "中文");
        assert_eq!(truncate("中文", 3), "中");
        assert_eq!(truncate("中a", 2), "中");
    }

    #[test]
    fn builds_lines_without_device() {
        let root = std::env::temp_dir().join("mox-wlan-tui-empty");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let app = App::new(&root);
        let lines = app.all_lines();
        assert!(lines.iter().any(|l| l.text.contains("没有检测到")));
        assert!(lines.iter().any(|l| l.text.contains("[q]")));
    }
}
