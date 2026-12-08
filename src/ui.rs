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
/// line editing (arrows, home/end, backspace) and inline slash completion.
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
    read_editable(prompt, None)
}

/// The session prompt: framed box with a footer hint under it.
pub fn read_boxed(footer: &str) -> Option<String> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return read_line("");
    }
    read_editable("", Some(footer))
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

/// The rest of the command the line is already a prefix of, if any.
/// One suggestion keeps the display on a single line.
fn suggestion(line: &str) -> Option<&'static str> {
    if !line.starts_with('/') {
        return None;
    }
    let space = format!("{line} ");
    COMMANDS
        .iter()
        .copied()
        // A suggestion that only differs by a trailing space is noise.
        .filter(|c| c.starts_with(line) && c.trim_end() != line)
        // Prefer extending the word being typed over switching to a sibling.
        .min_by_key(|c| (!c.starts_with(&space), c.len()))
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

/// Terminal columns, so the box border can span the width.
fn width() -> u16 {
    terminal::size().map(|(w, _)| w).unwrap_or(80)
}

/// Bottom-aligned to the terminal width: "{" + content + padding + "}".
fn box_row(w: usize, content: &str) -> String {
    let pad = w.saturating_sub(str_width(content) + 3);
    format!("│ {content}{}│", " ".repeat(pad))
}

fn rule_row(w: usize, left: char, right: char) -> String {
    format!("{left}{}{right}", "─".repeat(w.saturating_sub(2)))
}

fn footer_row(w: usize, hint: &str) -> String {
    let hint: String = hint.chars().take(w.saturating_sub(4)).collect();
    let fill = w.saturating_sub(4 + hint.chars().count());
    format!("╰─{hint}{}─╯", " ".repeat(fill))
}

/// Printable width: escape sequences count as zero.
fn str_width(s: &str) -> usize {
    let mut n = 0;
    let mut esc = false;
    for c in s.chars() {
        if esc {
            if c == 'm' {
                esc = false;
            }
        } else if c == '\x1b' {
            esc = true;
        } else {
            n += 1;
        }
    }
    n
}

/// Redraw the prompt. With a footer it becomes the framed two-row box; with
/// none it is a plain single line (used by the /provider add wizard).
/// Either way the same rows are redrawn in place, so nothing can stack up.
fn draw(prompt: &str, footer: Option<&str>, line: &Line, ghost: Option<&str>, first: bool) {
    let seq = render(prompt, footer, line, ghost, first);
    let mut out = stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// The exact bytes one redraw emits. Kept separate so a test can assert the
/// "never stacks up" invariant: a known number of rows, always the same rows.
fn render(prompt: &str, footer: Option<&str>, line: &Line, ghost: Option<&str>, first: bool) -> String {
    let text = line.text();
    let tail = ghost.map(|g| gray(&g[line.buf.len().min(g.len())..]));
    let w = width().max(2) as usize;
    if let Some(footer) = footer {
        // Invariant: when we return, the cursor rests on the input row.
        // Coming back we are one row below the top, so step up first.
        let mut seq = String::new();
        if !first {
            seq.push_str("\x1b[1A");
        }
        // "│ ❯ " + text + "│" must fit one row: scroll horizontally instead of
        // wrapping, which would break the cursor arithmetic.
        let room = w.saturating_sub(5);
        let start = line.cur.saturating_sub(room.saturating_sub(1));
        let visible: String = line.buf.iter().skip(start).take(room).collect();
        let mut content = format!("{} {visible}", cyan("❯"));
        if start == 0 && line.buf.len() <= room {
            if let Some(t) = &tail {
                content.push_str(t);
            }
        }
        for row in [
            rule_row(w, '╭', '╮'),
            box_row(w, &content),
            footer_row(w, footer),
        ] {
            seq.push_str("\r\x1b[2K");
            seq.push_str(&gray(&row));
            seq.push('\n');
        }
        // Back to the input row, just past "│ ❯ ".
        let col = (line.cur - start) + 4;
        seq.push_str(&format!("\x1b[1A\x1b[{}G", col + 1));
        seq
    } else {
        let mut seq = format!("\r\x1b[2K{prompt}{text}");
        if let Some(t) = &tail {
            seq.push_str(t);
        }
        seq.push_str(&format!("\x1b[{}G", prompt.chars().count() + line.cur + 1));
        seq
    }
}

/// Clear the framed box (three rows) and leave the cursor on a fresh line.
fn clear_box() {
    let _ = write!(stdout(), "\r\x1b[2K\n\r\x1b[2K\n\r\x1b[2K\n");
}

fn read_editable(prompt: &str, footer: Option<&str>) -> Option<String> {
    let mut line = Line::default();
    // -1 = editing a fresh line, 0.. = steps back from the newest entry.
    let mut hist: i32 = -1;
    let mut saved: Vec<char> = vec![];
    terminal::enable_raw_mode().ok()?;
    let _ = execute!(stdout(), cursor::Hide);
    let mut first = true;
    let res = loop {
        let ghost = suggestion(&line.text())
            .map(|s| s.to_string())
            .filter(|s| s.len() > line.buf.len());
        draw(prompt, footer, &line, ghost.as_deref(), first);
        first = false;

        // Windows reports Press, Repeat and Release; only the first two count.
        let key = match event::read() {
            Ok(CEvent::Key(k)) if k.kind != KeyEventKind::Release => k,
            Ok(_) => continue,
            Err(_) => break None,
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => {
                let text = line.text();
                let _ = execute!(stdout(), cursor::Show);
                if footer.is_some() {
                    // Step up onto the box top row, then clear all three.
                    let _ = execute!(stdout(), cursor::MoveUp(1));
                    clear_box();
                } else {
                    let _ = write!(stdout(), "\r\x1b[2K\n");
                }
                let _ = write!(stdout(), "{}{text}\r\n", cyan("❯ "));
                let _ = stdout().flush();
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
                let _ = execute!(stdout(), cursor::Show);
                if footer.is_some() {
                    let _ = execute!(stdout(), cursor::MoveUp(1));
                    clear_box();
                } else {
                    let _ = write!(stdout(), "\r\x1b[2K\n");
                }
                let _ = write!(stdout(), "^{}\r\n", line.text());
                let _ = stdout().flush();
                break None;
            }
            KeyCode::Char('d') if ctrl => {
                let _ = execute!(stdout(), cursor::Show);
                if footer.is_some() {
                    let _ = execute!(stdout(), cursor::MoveUp(1));
                    clear_box();
                } else {
                    let _ = write!(stdout(), "\r\x1b[2K\n");
                }
                let _ = stdout().flush();
                break if line.buf.is_empty() { None } else { Some(line.text()) };
            }
            KeyCode::Esc => {
                line = Line::default();
                hist = -1;
            }
            KeyCode::Tab
            | KeyCode::Right
                if suggestion(&line.text()).is_some() && line.cur == line.buf.len() =>
            {
                let fill = suggestion(&line.text()).unwrap();
                line.buf = fill.chars().collect();
                line.cur = line.buf.len();
                hist = -1;
            }
            KeyCode::Up => {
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
            KeyCode::Down => {
                if hist >= 0 {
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
                    hist = -1;
                }
            }
        }
    };
    terminal::disable_raw_mode().ok();
    res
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
                    let _ = write!(out, "\r\x1b[2K{} {} ", frames[i % frames.len()], label2);
                    let _ = out.flush();
                    i += 1;
                    std::thread::sleep(Duration::from_millis(90));
                }
            }))
        } else {
            None
        };
        Spinner { stop, handle }
    }
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
            let mut out = stdout();
            let _ = write!(out, "\r\x1b[2K");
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
                if kind == KeyEventKind::Release {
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
    use super::{box_row, footer_row, render, rule_row, str_width, suggestion, Line};
    use crossterm::event::KeyCode;

    #[test]
    fn suggests_the_shortest_remaining_command() {
        assert_eq!(suggestion("/mod"), Some("/model"));
        assert_eq!(suggestion("/provider a"), Some("/provider add"));
        assert_eq!(suggestion("/model add"), None);
        assert_eq!(suggestion("hello"), None);
        // an exact command word prefers its own arguments over a sibling
        assert_eq!(suggestion("/model"), Some("/model add "));
        assert_eq!(suggestion("/model x"), None);
    }

    #[test]
    fn every_box_row_is_exactly_the_terminal_width() {
        // Below ~8 columns the fixed "│ ❯ " prefix cannot fit; a real
        // terminal is never that narrow.
        for w in [8usize, 20, 80, 200] {
            assert_eq!(str_width(&rule_row(w, '╭', '╮')), w);
            assert_eq!(str_width(&box_row(w, "❯ hi")), w);
            assert_eq!(str_width(&footer_row(w, "? for shortcuts")), w);
            // an over-long footer must not push the border off the screen
            assert_eq!(str_width(&footer_row(w, &"x".repeat(300))), w);
        }
        // colours do not count toward the width
        assert_eq!(str_width("\x1b[90mab\x1b[0m"), 2);
    }

    #[test]
    fn a_boxed_redraw_touches_exactly_three_rows() {
        let mut l = Line::default();
        for c in "/model".chars() {
            l.edit(&crossterm::event::KeyCode::Char(c));
        }
        let seq = render("", Some("hint"), &l, None, true);
        // three rows, each cleared from column 1
        assert_eq!(seq.matches("\r\x1b[2K").count(), 3);
        assert_eq!(seq.matches('\n').count(), 3);
        // the cursor is parked one row up, on the input row
        assert!(seq.ends_with('G'), "cursor ends at an absolute column");
        assert!(seq.contains("\x1b[1A"));
        assert_eq!(seq.matches("\x1b[1A").count(), 1, "a first draw must not step up");
        // a redraw first steps up from the resting row
        let again = render("", Some("hint"), &l, None, false);
        assert_eq!(again.matches("\x1b[1A").count(), 2);
    }

    #[test]
    fn a_long_line_scrolls_instead_of_wrapping() {
        let mut l = Line::default();
        for c in "x".repeat(400).chars() {
            l.edit(&crossterm::event::KeyCode::Char(c));
        }
        let seq = render("", Some("hint"), &l, None, true);
        let rows: Vec<&str> = seq.split('\n').collect();
        assert_eq!(rows.len(), 4, "one row per box line, never more");
        for r in &rows[1..3] {
            assert_eq!(str_width(r.trim_start_matches("\r\x1b[2K")), super::width().max(2) as usize);
        }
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
