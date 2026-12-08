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
    if !interactive() {
        return piped(prompt);
    }
    read_editable(prompt, None)
}

/// The session prompt: a framed box with a footer hint under it.
pub fn read_boxed(footer: &str) -> Option<String> {
    if !interactive() {
        return piped("");
    }
    read_editable("", Some(footer))
}

fn interactive() -> bool {
    std::io::stdout().is_terminal() && std::io::stdin().is_terminal()
}

fn piped(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
        Err(_) => None,
    }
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

fn width() -> usize {
    terminal::size().map(|(w, _)| w as usize).unwrap_or(80).max(8)
}

/// Columns one character occupies on screen. CJK, Hangul, kana, fullwidth
/// forms and emoji are double width; treating them as one leaves the box border
/// short and the cursor in the wrong place.
fn char_width(c: char) -> usize {
    let u = c as u32;
    // Combining marks sit on the previous character.
    if (0x0300..=0x036F).contains(&u) || (0xFE00..=0xFE0F).contains(&u) {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&u)      // Hangul Jamo
        || (0x2E80..=0x303E).contains(&u)          // CJK radicals, punctuation
        || (0x3041..=0x33FF).contains(&u)          // kana, CJK compat
        || (0x3400..=0x4DBF).contains(&u)          // CJK ext A
        || (0x4E00..=0x9FFF).contains(&u)          // CJK unified
        || (0xA000..=0xA4CF).contains(&u)          // Yi
        || (0xAC00..=0xD7A3).contains(&u)          // Hangul syllables
        || (0xF900..=0xFAFF).contains(&u)          // CJK compat ideographs
        || (0xFE30..=0xFE6F).contains(&u)          // CJK compat forms
        || (0xFF00..=0xFF60).contains(&u)          // fullwidth forms
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1F64F).contains(&u)        // emoji
        || (0x1F680..=0x1F6FF).contains(&u)        // transport emoji
        || (0x1F900..=0x1F9FF).contains(&u)
        || (0x1FA70..=0x1FAFF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u);       // CJK ext B+
    if wide {
        2
    } else {
        1
    }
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
            n += char_width(c);
        }
    }
    n
}

fn rule_row(w: usize, left: char, right: char) -> String {
    format!("{left}{}{right}", "─".repeat(w.saturating_sub(2)))
}

/// "│ content<pad>│", exactly `w` columns wide.
fn box_row(w: usize, content: &str) -> String {
    let pad = w.saturating_sub(str_width(content) + 3);
    format!("│ {content}{}│", " ".repeat(pad))
}

/// "╰─hint<pad>─╯", exactly `w` columns wide.
fn footer_row(w: usize, hint: &str) -> String {
    let hint: String = hint.chars().take(w.saturating_sub(5)).collect();
    let fill = w.saturating_sub(4 + hint.chars().count());
    format!("╰─{hint}{}─╯", " ".repeat(fill))
}

/// The exact bytes one redraw emits.
///
/// The box is three rows and, when this returns, the cursor rests on the input
/// row (the middle one). Rows are separated by `\n` and the last row has none:
/// a newline written on the bottom screen row scrolls the terminal, which is
/// what used to make every keystroke push the whole screen up one line.
fn render(prompt: &str, footer: Option<&str>, line: &Line, ghost: Option<&str>, first: bool) -> String {
    let text = line.text();
    let tail = ghost.map(|g| gray(&g[line.buf.len().min(g.len())..]));
    let w = width();
    if let Some(footer) = footer {
        let mut seq = String::new();
        // We rest on the input row, one below the top: step up first.
        if !first {
            seq.push_str("\x1b[1A");
        }
        // "│ ❯ " + text + "│" must fit one row, so scroll instead of wrapping:
        // a wrapped row would break every cursor calculation below. Budget is in
        // display columns, so wide characters eat two.
 let room = w.saturating_sub(6);
 // Drop characters off the left until the rest fits: the cursor sits on
 // the right, so the tail is the part worth keeping.
 let mut start = 0;
 let mut used: usize = line.buf.iter().map(|c| char_width(*c)).sum();
 while start < line.buf.len() && used > room {
 used -= char_width(line.buf[start]);
 start += 1;
 }
 // The cursor must stay visible: Home (or any left move) can put it
 // before the trimmed window, which also panicked the slice below.
 let mut end = line.buf.len();
 if line.cur < start {
 start = line.cur;
 let mut w = 0;
 end = start;
 while end < line.buf.len() && w + char_width(line.buf[end]) <= room {
 w += char_width(line.buf[end]);
 end += 1;
 }
 }
 let visible: String = line.buf[start..end].iter().collect();
 let mut content = format!("{} {visible}", cyan("❯"));
 if start == 0 && end == line.buf.len() {
            if let Some(t) = &tail {
                content.push_str(t);
            }
        }
        let rows = [
            rule_row(w, '╭', '╮'),
            box_row(w, &content),
            footer_row(w, footer),
        ];
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                seq.push('\n');
            }
            seq.push_str("\r\x1b[2K");
            seq.push_str(&gray(row));
        }
        // Back up to the input row, just past "│ ❯ ". The column is a display
        // position, not a char index: wide characters take two columns.
        let col: usize = 4 + line.buf[start.min(line.buf.len())..line.cur.min(line.buf.len())]
            .iter()
            .map(|c| char_width(*c))
            .sum::<usize>();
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

fn draw(prompt: &str, footer: Option<&str>, line: &Line, ghost: Option<&str>, first: bool) {
    let seq = render(prompt, footer, line, ghost, first);
    let mut out = stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Clear the prompt and leave the cursor ready to write a transcript line from
/// column 1. No trailing newline, for the same bottom-row reason as render().
fn wipe(boxed: bool) {
    if boxed {
        // Cursor rests on the input row; go to the top row and clear down.
        let _ = write!(stdout(), "\x1b[1A\r\x1b[2K\n\r\x1b[2K\n\r\x1b[2K\x1b[2A");
    } else {
        let _ = write!(stdout(), "\r\x1b[2K");
    }
    let _ = stdout().flush();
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
 Ok(CEvent::Resize(_, _)) => {
 // The terminal reflowed what we painted and the cursor is no longer
 // where we left it, so a relative wipe would miss. Erase whatever
 // sits below the cursor and paint a fresh box at the new width.
 let _ = write!(stdout(), "\r\x1b[J");
 let _ = stdout().flush();
 first = true;
 continue;
 }
            Ok(_) => continue,
            Err(_) => break None,
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => {
                let text = line.text();
                let _ = execute!(stdout(), cursor::Show);
                wipe(footer.is_some());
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
                wipe(footer.is_some());
                let _ = write!(stdout(), "^{}\r\n", line.text());
                let _ = stdout().flush();
                break None;
            }
            KeyCode::Char('d') if ctrl => {
                let _ = execute!(stdout(), cursor::Show);
                wipe(footer.is_some());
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

/// Set once the first token of a turn has been painted, so the spinner knows
/// to get off the line before it can erase the answer.
static STREAMING: AtomicBool = AtomicBool::new(false);

/// Call before each turn so the spinner runs and the stream starts clean.
pub fn turn_start() {
    STREAMING.store(false, Ordering::Relaxed);
}

pub fn emit_text(agent: &str, text: &str, multi: bool) {
    let mut out = stdout();
    // First token of a turn: wipe the spinner line we are inheriting.
    // Only on a terminal, and only when a colour cap is wanted anyway: piped
    // output must stay free of escapes.
    let first = !STREAMING.swap(true, Ordering::Relaxed);
    if first && tty() {
        let _ = write!(out, "\r\x1b[2K");
    }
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
        let handle = if tty() {
            let stop2 = stop.clone();
            Some(std::thread::spawn(move || {
                let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let mut i = 0;
                while !stop2.load(Ordering::Relaxed) {
                    // Text is arriving: never paint over it. The first token
                    // wipes this line itself.
                    if !STREAMING.load(Ordering::Relaxed) {
                        let mut out = stdout();
                        let _ = write!(out, "\r\x1b[2K{} {} ", frames[i % frames.len()], label);
                        let _ = out.flush();
                    }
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
            // Clearing would erase the first line of the answer.
            if !STREAMING.load(Ordering::Relaxed) {
                let _ = write!(stdout(), "\r\x1b[2K");
                let _ = stdout().flush();
            }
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
            let marker = if i == idx { cyan("❯ ") } else { "  ".to_string() };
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
    use super::*;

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

    #[test]
    fn width_counts_display_columns() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('日'), 2);
        assert_eq!(char_width('の'), 2);
        assert_eq!(char_width('한'), 2);
        assert_eq!(char_width('🚀'), 2);
        assert_eq!(char_width('\u{0301}'), 0, "combining accent takes no room");
        // a row of wide characters must not overflow the border
        let w = 40;
        let row = box_row(w, "❯ 日本語のテスト");
        assert_eq!(str_width(&row), w);
    }

    #[test]
    fn every_box_row_is_exactly_the_terminal_width() {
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

    /// Just enough of a terminal to catch cursor drift: CR, LF, CUU, CHA, EL.
    struct Screen {
        grid: Vec<Vec<char>>,
        row: usize,
        col: usize,
    }

    impl Screen {
        fn new(rows: usize, cols: usize) -> Self {
            Screen {
                grid: vec![vec![' '; cols]; rows],
                // pretend a session is already on screen above the box
                row: 5,
                col: 0,
            }
        }
        /// Apply bytes. Returns the row that scrolled, if the screen had to move.
        fn write(&mut self, seq: &str) -> Option<usize> {
            let cols = self.grid[0].len();
            let b: Vec<char> = seq.chars().collect();
            let mut i = 0;
            let mut scrolled = None;
            while i < b.len() {
                match b[i] {
                    '\r' => self.col = 0,
                    '\n' => {
                        if self.row + 1 == self.grid.len() {
                            scrolled = Some(self.row);
                        } else {
                            self.row += 1;
                        }
                    }
                    '\x1b' => {
                        let mut j = i + 2;
                        let mut num = String::new();
                        while j < b.len() && (b[j].is_ascii_digit() || b[j] == ';') {
                            num.push(b[j]);
                            j += 1;
                        }
                        let n: usize = num.parse().unwrap_or(0);
                        match b.get(j) {
                            Some('A') => self.row = self.row.saturating_sub(n.max(1)),
                            Some('G') => self.col = n.saturating_sub(1).min(cols - 1),
                            Some('K') => {
                                for k in self.col..cols {
                                    self.grid[self.row][k] = ' ';
                                }
                            }
                            _ => {}
                        }
                        i = j;
                    }
                    ch => {
                        if !ch.is_control() {
                            if self.col < cols {
                                self.grid[self.row][self.col] = ch;
                            }
                            self.col = (self.col + 1).min(cols - 1);
                        }
                    }
                }
                i += 1;
            }
            scrolled
        }
        fn rows(&self) -> Vec<String> {
            self.grid
                .iter()
                .map(|r| r.iter().collect::<String>().trim_end().to_string())
                .collect()
        }
    }

    #[test]
    fn a_redraw_touches_three_rows_and_parks_on_the_input_row() {
        let mut l = Line::default();
        for c in "/mod".chars() {
            l.edit(&KeyCode::Char(c));
        }
        let seq = render("", Some("hint"), &l, None, true);
        assert_eq!(seq.matches('\n').count(), 2, "no trailing newline");
        assert_eq!(seq.matches('\r').count(), 3, "one clear per row");
        assert!(!seq.ends_with('\n'));
        assert_eq!(seq.matches("\x1b[1A").count(), 1, "first draw must not step up");

        let again = render("", Some("hint"), &l, None, false);
        assert_eq!(again.matches("\x1b[1A").count(), 2);
        assert_eq!(again.matches('\n').count(), 2);
    }

    #[test]
    fn typing_never_moves_the_box() {
        let mut screen = Screen::new(24, 80);
        let mut l = Line::default();
        screen.write(&render("", Some("hint"), &l, None, true));
        let input_row = screen.row;

        for (n, ch) in "/model add x".chars().enumerate() {
            l.edit(&KeyCode::Char(ch));
            if screen.write(&render("", Some("hint"), &l, None, false)).is_some() {
                panic!("redraw scrolled the screen on key {n}");
            }
            assert_eq!(screen.row, input_row, "cursor drifted on key {n}");
        }
        let rows = screen.rows();
        assert!(rows[input_row - 1].starts_with('╭'), "top rule stayed put");
        assert!(rows[input_row].contains("❯ /model add x"));
        assert!(rows[input_row + 1].starts_with("╰─"), "footer stayed put");
        assert!(rows[input_row + 2].is_empty(), "nothing leaked below the box");
    }

    #[test]
    fn submit_does_not_scroll_and_leaves_a_clean_transcript() {
        let mut screen = Screen::new(24, 80);
        let mut l = Line::default();
        for c in "hi".chars() {
            l.edit(&KeyCode::Char(c));
        }
        screen.write(&render("", Some("hint"), &l, None, true));
        let top = screen.row - 1;
        // the bytes wipe() + the transcript write produce
        screen.write("\x1b[1A\r\x1b[2K\n\r\x1b[2K\n\r\x1b[2K\x1b[2A");
        screen.write("❯ hi\r\n");
        let rows = screen.rows();
        assert_eq!(rows[top], "❯ hi", "answer echoed where the box was");
        assert!(rows[top + 1].is_empty() && rows[top + 2].is_empty());
    }
}
