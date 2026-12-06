// Streaming markdown -> ANSI, line-buffered.
use crate::ui::{bold, cyan, gray};

pub struct Markdown {
    buf: String,
    fence: bool,
}

impl Markdown {
    pub fn new() -> Self {
        Markdown { buf: String::new(), fence: false }
    }

    pub fn push(&mut self, text: &str) -> String {
        self.buf.push_str(text);
        let mut out = String::new();
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=i).collect();
            out.push_str(&self.line(line.trim_end_matches('\n')));
            out.push('\n');
        }
        out
    }


    fn line(&mut self, l: &str) -> String {
        if l.starts_with("```") {
            if self.fence {
                self.fence = false;
                return gray("└──────────────");
            }
            self.fence = true;
            let lang = l[3..].trim();
            return gray(&format!("┌─ {}", if lang.is_empty() { "code" } else { lang }));
        }
        if self.fence {
            return format!("{} {}", cyan("│"), gray(l));
        }
        if l.starts_with('#') {
            return bold(&cyan(l.trim_start_matches('#').trim()));
        }
        if l.starts_with("- ") || l.starts_with("* ") {
            return format!("{} {}", cyan("•"), &l[2..]);
        }
        if l.starts_with("> ") {
            return format!("{}{}", gray("│ "), gray(&l[2..]));
        }
        if l.trim() == "---" {
            return gray("────────────────────────────────");
        }
        inline(l)
    }
}

fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    // code spans first, then **bold**
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            out.push_str(&rest[..start]);
            out.push_str(&cyan(&after[..end]));
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    bold_spans(&out)
}

fn bold_spans(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("**") {
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            out.push_str(&rest[..start]);
            out.push_str(&bold(&after[..end]));
            rest = &after[end + 2..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    out
}

impl Markdown {
    /// Emit the buffered partial line (no trailing newline yet).
    pub fn flush(&mut self) -> String {
        let rest = std::mem::take(&mut self.buf);
        if rest.is_empty() {
            String::new()
        } else {
            self.line(&rest)
        }
    }
}
