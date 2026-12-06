use crossterm::event::{self, Event as CEvent, KeyCode, KeyEvent};
use crossterm::{cursor, execute, terminal};
use std::io::{stdout, BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn tty() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn paint(code: &str) -> impl Fn(&str) -> String + '_ {
    move |s: &str| {
        if tty() {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

pub fn bold(s: &str) -> String { paint("1")(s) }
pub fn red(s: &str) -> String { paint("31")(s) }
pub fn green(s: &str) -> String { paint("32")(s) }
pub fn yellow(s: &str) -> String { paint("33")(s) }
pub fn cyan(s: &str) -> String { paint("36")(s) }
pub fn magenta(s: &str) -> String { paint("35")(s) }
pub fn gray(s: &str) -> String { paint("90")(s) }

/// Read one line from stdin. Piped stdin yields successive lines.
pub fn read_line(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
        Err(_) => None,
    }
}

pub fn emit_text(agent: &str, text: &str, multi: bool) {
    let mut out = stdout();
    if multi {
        let _ = write!(out, "{} ", magenta(&format!("[{agent}]")));
    }
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

pub struct Spinner {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    label: String,
}

impl Spinner {
    pub fn start(label: &str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let label = label.to_string();
        let enabled = tty();
        let handle = if enabled {
            let stop2 = stop.clone();
            let label2 = label.clone();
            Some(std::thread::spawn(move || {
                let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
                let mut i = 0;
                while !stop2.load(Ordering::Relaxed) {
                    let mut out = stdout();
                    let _ = write!(out, "\r{} {}   ", frames[i % frames.len()], label2);
                    let _ = out.flush();
                    i += 1;
                    std::thread::sleep(Duration::from_millis(90));
                }
            }))
        } else {
            None
        };
        Spinner { stop, handle, label }
    }
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
            let mut out = stdout();
            let _ = write!(out, "\r{}\r", " ".repeat(self.label.chars().count() + 6));
            let _ = out.flush();
        }
    }
}

/// Arrow-key picker. Returns None when cancelled.
pub fn pick(title: &str, items: &[(String, String)], current: Option<&str>) -> Option<usize> {
    if !tty() {
        return Some(
            current
                .and_then(|c| items.iter().position(|(n, _)| n == c))
                .unwrap_or(0),
        );
    }
    let mut idx = current
        .and_then(|c| items.iter().position(|(n, _)| n == c))
        .unwrap_or(0);
    let mut out = stdout();
    let mut lines = 0usize;
    let mut draw = |idx: usize, first: bool| {
        if !first {
            let _ = execute!(out, cursor::MoveUp(lines as u16));
            for _ in 0..lines {
                let _ = execute!(out, terminal::Clear(terminal::ClearType::CurrentLine));
                let _ = write!(out, "\n");
            }
            let _ = execute!(out, cursor::MoveUp(lines as u16));
        }
        let mut n = 0;
        let _ = execute!(out, cursor::Hide);
        let _ = writeln!(out, "{}", bold(title));
        n += 1;
        for (i, (name, desc)) in items.iter().enumerate() {
            let marker = if i == idx { cyan("❯ ") } else { "  ".into() };
            let label = if i == idx { bold(name) } else { name.clone() };
            if desc.is_empty() {
                let _ = writeln!(out, "{marker}{label}");
            } else {
                let _ = writeln!(out, "{marker}{label}  {}", gray(desc));
            }
            n += 1;
        }
        let _ = writeln!(out, "{}", gray("↑↓ move · enter select · esc cancel"));
        n += 1;
        let _ = out.flush();
        lines = n;
    };
    terminal::enable_raw_mode().ok()?;
    draw(idx, true);
    let result = loop {
        match event::read() {
            Ok(CEvent::Key(KeyEvent { code, .. })) => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    idx = (idx + items.len() - 1) % items.len();
                    draw(idx, false);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    idx = (idx + 1) % items.len();
                    draw(idx, false);
                }
                KeyCode::Enter => break Some(idx),
                KeyCode::Esc => break None,
                KeyCode::Char('c') => break None,
                _ => {}
            },
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    let _ = execute!(stdout(), cursor::Show);
    terminal::disable_raw_mode().ok();
    result
}

pub fn newline() {
    let _ = writeln!(stdout());
}
