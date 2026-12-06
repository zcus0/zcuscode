use crossterm::event::{self, Event as CEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use std::io::{stdout, BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn tty() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn paint(code: &str) -> impl Fn(&str) -> String + '_ {
    move |s| {
        if tty() {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

pub fn bold(s: &str) -> String {
    paint("1")(s)
}
pub fn red(s: &str) -> String {
    paint("31")(s)
}
pub fn green(s: &str) -> String {
    paint("32")(s)
}
pub fn yellow(s: &str) -> String {
    paint("33")(s)
}
pub fn cyan(s: &str) -> String {
    paint("36")(s)
}
pub fn magenta(s: &str) -> String {
    paint("35")(s)
}
pub fn gray(s: &str) -> String {
    paint("90")(s)
}

/// Read one line from stdin. Piped stdin yields successive lines; a TTY gets
/// line editing (arrows, home/end, backspace) and slash-command completion.
pub fn read_line(prompt: &str) -> Option<String> {
    // Editing keys need a terminal, but not color.
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        print!("{prompt}");
        let _ = stdout().flush();
        let mut line = String::new();
        return match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
            Err(_) => None,
        };
    }
    read_editable(prompt)
}

const COMMANDS: &[&str] = &[
    "/help",
    "/new",
    "/quit",
    "/agents",
    "/agent build",
    "/agent plan",
    "/agent explore",
    "/agent review",
    "/models",
    "/provider",
    "/provider add",
    "/provider add openai",
    "/provider add anthropic",
    "/model",
    "/model add ",
    "/multi",
    "/multi off",
];

/// Completions for a partial line: any command the line is still a prefix of.
fn matches(line: &str) -> Vec<&'static str> {
    if !line.starts_with('/') {
        return vec![];
    }
    COMMANDS
        .iter()
        .copied()
        .filter(|c| c.starts_with(line) && *c != line)
        .collect()
}

thread_local! {
    static HISTORY: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The editable line, kept apart from drawing so it can be tested.
#[derive(Default)]
struct Line {
    buf: Vec<char>,
    cur: usize,
}

impl Line {
    fn text(&self) -> String {
        self.buf.iter().collect()
    }
    /// Apply a cursor or editing key. Returns false for keys handled elsewhere.
    fn edit(&mut self, code: &KeyCode) -> bool {
        match *code {
            KeyCode::Backspace => {
                if self.cur > 0 {
                    self.cur -= 1;
                    self.buf.remove(self.cur);
                }
            }
            KeyCode::Delete => {
                if self.cur < self.buf.len() {
                    self.buf.remove(self.cur);
                }
            }
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(self.buf.len()),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = self.buf.len(),
            KeyCode::Char(c) => {
                self.buf.insert(self.cur, c);
                self.cur += 1;
            }
            _ => return false,
        }
        true
    }
}

/// Windows reports Press, Repeat and Release for every key. Only Press/Repeat
/// may move the cursor, or typing and arrows double up.
fn accept(kind: KeyEventKind) -> bool {
    kind != KeyEventKind::Release
}

/// Erase the completion block drawn under the prompt line.
fn erase_block(shown: usize) {
    let mut out = stdout();
    for _ in 0..shown {
        let _ = execute!(
            out,
            cursor::MoveDown(1),
            terminal::Clear(terminal::ClearType::CurrentLine),
            cursor::MoveToColumn(0)
        );
    }
    if shown > 0 {
        let _ = execute!(out, cursor::MoveUp(shown as u16), cursor::MoveToColumn(0));
    }
}

fn read_editable(prompt: &str) -> Option<String> {
    let mut line = Line::default();
    let mut sel = 0usize;
    let mut shown = 0usize;
    // -1 = editing a fresh line, 0.. = steps back from the newest entry.
    let mut hist: i32 = -1;
    let mut saved: Vec<char> = vec![];
    terminal::enable_raw_mode().ok()?;
    let _ = execute!(stdout(), cursor::Hide);
    let res = loop {
        let cands = matches(&line.text());
        if sel >= cands.len() {
            sel = 0;
        }
        erase_block(shown);
        {
            let mut out = stdout();
            let text = line.text();
            let _ = write!(out, "\r{prompt}{text}");
            let _ = execute!(out, terminal::Clear(terminal::ClearType::UntilNewLine));
            shown = cands.len().min(7);
            for (i, c) in cands.iter().take(shown).enumerate() {
                let label = format!(" {} {}", if i == sel { "❯" } else { " " }, c);
                let _ = write!(out, "\r\n{}", if i == sel { bold(&label) } else { gray(&label) });
            }
            if shown > 0 {
                let _ = execute!(out, cursor::MoveUp(shown as u16));
            }
            let _ = execute!(out, cursor::MoveToColumn((prompt.chars().count() + line.cur) as u16));
            let _ = out.flush();
        }

        // Windows sends a Release event after every Press; act on Press only.
        let key = match event::read() {
            Ok(CEvent::Key(k)) if accept(k.kind) => k,
            Ok(_) => continue,
            Err(_) => break None,
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => {
                finish(&format!("\r{prompt}{}\r\n", line.text()));
                let text = line.text();
                if !text.trim().is_empty() {
                    HISTORY.with(|h| {
                        let mut h = h.borrow_mut();
                        if h.last() != Some(&text) {
                            h.push(text.clone());
                            if h.len() > 200 {
                                h.remove(0);
                            }
                        }
                    });
                }
                break Some(text);
            }
            KeyCode::Char('c') if ctrl => {
                finish(&format!("\r{prompt}{}^C\r\n", line.text()));
                break None;
            }
            KeyCode::Char('d') if ctrl => {
                finish(&format!("\r{prompt}{}\r\n", line.text()));
                break if line.buf.is_empty() { None } else { Some(line.text()) };
            }
            KeyCode::Esc => {
                finish(&format!("\r{prompt}{}\r\n", line.text()));
                break None;
            }
            KeyCode::Tab => {
                if let Some(c) = cands.get(sel) {
                    line.buf = c.chars().collect();
                    line.cur = line.buf.len();
                    sel = 0;
                }
            }
            KeyCode::Up => {
                if !cands.is_empty() {
                    sel = (sel + cands.len() - 1) % cands.len();
                } else {
                    let n = HISTORY.with(|h| h.borrow().len()) as i32;
                    if hist + 1 < n {
                        if hist < 0 {
                            saved = line.buf.clone();
                        }
                        hist += 1;
                        let i = (n - 1 - hist) as usize;
                        line.buf = HISTORY.with(|h| h.borrow()[i].chars().collect());
                        line.cur = line.buf.len();
                    }
                }
            }
            KeyCode::Down => {
                if !cands.is_empty() {
                    sel = (sel + 1) % cands.len();
                } else if hist >= 0 {
                    hist -= 1;
                    line.buf = if hist < 0 {
                        saved.clone()
                    } else {
                        HISTORY.with(|h| {
                            let b = h.borrow();
                            b[b.len() - 1 - hist as usize].chars().collect()
                        })
                    };
                    line.cur = line.buf.len();
                }
            }
            _ => {
                if ctrl {
                    continue;
                }
                if line.edit(&key.code) {
                    sel = 0;
                    hist = -1;
                }
            }
        }
    };
    let _ = execute!(stdout(), cursor::Show);
    terminal::disable_raw_mode().ok();
    res
}

/// Replace the prompt line with the final text, clear the block, show the cursor.
fn finish(line: &str) {
    let mut out = stdout();
    let _ = execute!(out, cursor::Show, cursor::MoveToColumn(0));
    let _ = write!(out, "{line}");
    let _ = execute!(out, terminal::Clear(terminal::ClearType::UntilNewLine));
    let _ = out.flush();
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
                let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let mut i = 0;
                while !stop2.load(Ordering::Relaxed) {
                    let mut out = stdout();
                    let _ = write!(out, "\r{} {} ", frames[i % frames.len()], label2);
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
    if !tty() || items.is_empty() {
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
            let marker = if i == idx { cyan("❯ ") } else { " ".into() };
            let label = if i == idx { bold(name) } else { name.clone() };
            if desc.is_empty() {
                let _ = writeln!(out, "{marker}{label}");
            } else {
                let _ = writeln!(out, "{marker}{label} {}", gray(desc));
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
            Ok(CEvent::Key(KeyEvent { code, kind, .. })) => {
                if !accept(kind) {
                    continue;
                }
                match code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        idx = (idx + items.len() - 1) % items.len();
                        draw(idx, false);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        idx = (idx + 1) % items.len();
                        draw(idx, false);
                    }
                    KeyCode::Enter => break Some(idx),
                    KeyCode::Esc | KeyCode::Char('q') => break None,
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    let _ = execute!(out, cursor::Show);
    terminal::disable_raw_mode().ok();
    result
}

pub fn newline() {
    let _ = writeln!(stdout());
}

#[cfg(test)]
mod tests {
    use super::{matches, Line};
    use crossterm::event::KeyCode;

    #[test]
    fn completes_whole_words_only() {
        assert!(matches("/pro").contains(&"/provider"));
        assert!(matches("/provider a").contains(&"/provider add"));
        assert!(matches("/provider add ").contains(&"/provider add openai"));
        assert!(matches("/provider ad").contains(&"/provider add"));
        assert!(matches("/model x").is_empty());
        assert!(matches("hello").is_empty());
    }

    #[test]
    fn release_events_are_ignored() {
        use super::accept;
        use crossterm::event::KeyEventKind;
        assert!(accept(KeyEventKind::Press));
        assert!(accept(KeyEventKind::Repeat));
        assert!(!accept(KeyEventKind::Release), "Release must not move the cursor");
    }

    #[test]
    fn cursor_moves_one_step_per_key() {
        let mut l = Line::default();
        for c in "abc".chars() {
            l.edit(&KeyCode::Char(c));
        }
        assert_eq!(l.text(), "abc");
        l.edit(&KeyCode::Left);
        l.edit(&KeyCode::Left);
        assert_eq!(l.cur, 1);
        l.edit(&KeyCode::Char('X'));
        assert_eq!(l.text(), "aXbc");
        l.edit(&KeyCode::Right);
        l.edit(&KeyCode::Char('Y'));
        assert_eq!(l.text(), "aXbYc", "one Right must walk exactly one char");
        l.edit(&KeyCode::End);
        l.edit(&KeyCode::Backspace);
        assert_eq!(l.text(), "aXbY");
        l.edit(&KeyCode::Home);
        assert_eq!(l.cur, 0);
        l.edit(&KeyCode::Delete);
        assert_eq!(l.text(), "XbY");
    }
}
