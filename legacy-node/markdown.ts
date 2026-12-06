// Streaming markdown -> ANSI. Line-buffered: partial lines wait for their newline.
import { c, wrapText } from "./ui.ts";

const inline = (s: string) =>
  s
    .replace(/`([^`]+)`/g, (_, x) => c.cyan(x))
    .replace(/\*\*([^*]+)\*\*/g, (_, x) => c.bold(x))
    .replace(/(^|\s)\*([^*\n]+)\*/g, (_, sp, x) => sp + c.bold(x));

export class Markdown {
  private buf = "";
  private fence = false;
  private lang = "";

  push(text: string): string {
    this.buf += text;
    let out = "";
    let i: number;
    while ((i = this.buf.indexOf("\n")) >= 0) {
      out += this.line(this.buf.slice(0, i)) + "\n";
      this.buf = this.buf.slice(i + 1);
    }
    return out;
  }

  flush(): string {
    const rest = this.buf;
    this.buf = "";
    return rest ? this.line(rest) : "";
  }

  private line(l: string): string {
    if (l.startsWith("```")) {
      if (this.fence) {
        this.fence = false;
        return c.gray("└" + "─".repeat(Math.min(60, 20)));
      }
      this.fence = true;
      this.lang = l.slice(3).trim();
      return c.gray("┌─ " + (this.lang || "code"));
    }
    if (this.fence) return c.cyan("│ ") + c.gray(l);
    if (/^#{1,6}\s/.test(l)) return c.bold(c.cyan(l.replace(/^#+\s*/, "")));
    if (/^\s*[-*]\s/.test(l)) return l.replace(/^(\s*)[-*]\s/, (_, sp) => sp + c.cyan("• "));
    if (/^\s*\d+\.\s/.test(l)) return l.replace(/^(\s*\d+\.)\s/, (_, n) => c.cyan(n) + " ");
    if (/^\s*>\s?/.test(l)) return c.gray("│ ") + c.gray(l.replace(/^\s*>\s?/, ""));
    if (/^\s*(---|\*\*\*)\s*$/.test(l)) return c.gray("─".repeat(Math.min(60, 40)));
    return inline(l);
  }
}

// Render a finished markdown string (used for the final -p answer).
export function renderMarkdown(s: string): string {
  const m = new Markdown();
  return (m.push(s + "\n") + m.flush()).replace(/\n$/, "");
}

export { wrapText };
