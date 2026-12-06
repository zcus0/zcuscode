// Terminal UI helpers: colors, wrapping, spinner, key reading, picker. No deps.
import { stdin, stdout } from "node:process";
import { createInterface, type Interface } from "node:readline/promises";

const tty = () => !!stdout.isTTY && !process.env.NO_COLOR;

const wrap = (code: number) => (s: string) => (tty() ? `\x1b[${code}m${s}\x1b[0m` : s);
export const c = {
  dim: wrap(2),
  bold: wrap(1),
  red: wrap(31),
  green: wrap(32),
  yellow: wrap(33),
  blue: wrap(34),
  magenta: wrap(35),
  cyan: wrap(36),
  gray: wrap(90),
};

export const stripAnsi = (s: string) => s.replace(/\x1b\[[0-9;]*m/g, "");
const width = () => Math.min(stdout.columns || 100, 140);

export function wrapText(s: string, indent = ""): string {
  const w = width() - stripAnsi(indent).length;
  const out: string[] = [];
  for (const para of s.split("\n")) {
    if (!para) { out.push(""); continue; }
    let line = "";
    for (const word of para.split(/(\s+)/)) {
      if (stripAnsi(line).length + stripAnsi(word).length > w && line) {
        out.push(line);
        line = word.trimStart();
      } else line += word;
    }
    out.push(line);
  }
  return out.join("\n");
}

export function emitText(agent: string, text: string, opts: { multi?: boolean } = {}) {
  const tag = opts.multi ? c.magenta(`[${agent}] `) : "";
  stdout.write(tag + wrapText(text).replace(/\n/g, "\n" + (opts.multi ? " ".repeat(agent.length + 3) : "")));
}

export function emitTool(agent: string, name: string, input: any, multi = false) {
  const tag = multi ? c.magenta(`[${agent}] `) : "";
  let detail = "";
  if (name === "bash") detail = input?.command ?? "";
  else if (name === "read" || name === "write" || name === "edit") detail = input?.path ?? "";
  else if (name === "glob" || name === "grep") detail = input?.pattern ?? "";
  else if (name === "task") detail = `${input?.agent}: ${input?.prompt ?? ""}`;
  const line = `\n${tag}${c.cyan("◆ " + name)} ${c.gray(String(detail).slice(0, 200))}\n`;
  stdout.write(line);
}

export class Spinner {
  private t?: NodeJS.Timeout;
  private i = 0;
  private label = "";
  private on = false;
  start(label = "thinking") {
    if (!tty()) return;
    this.label = label;
    this.on = true;
    this.t = setInterval(() => {
      this.i = (this.i + 1) % 10;
      stdout.write(`\r${c.gray("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"[this.i] + " " + this.label + "   ")}`);
    }, 90);
  }
  stop() {
    if (!this.on) return;
    this.on = false;
    clearInterval(this.t);
    stdout.write("\r" + " ".repeat(this.label.length + 6) + "\r");
  }
}

export async function readLine(prompt: string): Promise<string | null> {
  if (!stdin.isTTY) {
    // Piped stdin: readline/promises hangs on EOF between questions. Queue lines instead.
    if (!piped) {
      piped = [];
      let buf = "";
      for await (const chunk of stdin) buf += chunk;
      piped = buf.split(/\r?\n/);
      if (piped.at(-1) === "") piped.pop();
    }
    const next = piped.shift();
    if (next === undefined) return null;
    stdout.write(prompt + next + "\n");
    return next;
  }
  if (!rl) rl = createInterface({ input: stdin, output: stdout });
  try {
    return (await rl.question(prompt)) ?? null;
  } catch {
    rl = null;
    return null; // ctrl-c
  }
}

let piped: string[] | null = null;
let rl: Interface | null = null;
export const closeUI = () => rl?.close();

export async function pick<T extends { name: string; description?: string }>(
  title: string,
  items: T[],
  opts: { current?: string } = {},
): Promise<T | null> {
  if (!stdin.isTTY || !tty()) return items.find((i) => i.name === opts.current) ?? items[0] ?? null;
  rl?.close(); // picker reads raw keys; readline must not own stdin
  rl = null;
  const sel = Math.max(0, items.findIndex((i) => i.name === opts.current));
  const draw = (idx: number) => {
    let s = "\x1b[?25l";
    s += c.bold(title) + "\n";
    items.forEach((it, i) => {
      const line = `${i === idx ? c.cyan("❯ ") : "  "}${i === idx ? c.bold(it.name) : it.name}${it.description ? "  " + c.gray(it.description) : ""}`;
      s += line + "\n";
    });
    s += c.gray("↑↓ move · enter select · esc cancel");
    stdout.write(s);
    return items.length + 2;
  };
  let idx = sel;
  let lines = draw(idx);
  const redraw = () => {
    stdout.write(`\x1b[${lines}A`);
    for (let i = 0; i < lines; i++) stdout.write("\x1b[2K\r\n");
    stdout.write(`\x1b[${lines}A`);
    lines = draw(idx);
  };
  stdin.setRawMode?.(true);
  stdin.resume();
  stdin.setEncoding("utf8");
  return new Promise((resolve) => {
    let buf = "";
    const done = (v: T | null) => {
      stdin.off("data", onKey);
      stdin.setRawMode?.(false);
      stdin.pause();
      stdout.write("\x1b[?25h");
      resolve(v);
    };
    const onKey = (d: string) => {
      buf += d;
      while (buf) {
        if (buf.startsWith("\x1b")) {
          if (buf.length < 3) return; // partial escape sequence
          const seq = buf.slice(0, 3);
          buf = buf.slice(3);
          if (seq === "\x1b[A") { idx = (idx - 1 + items.length) % items.length; redraw(); }
          else if (seq === "\x1b[B") { idx = (idx + 1) % items.length; redraw(); }
          else if (seq === "\x1b") return done(null);
          continue;
        }
        const ch = buf[0];
        buf = buf.slice(1);
        if (ch === "k") { idx = (idx - 1 + items.length) % items.length; redraw(); }
        else if (ch === "j") { idx = (idx + 1) % items.length; redraw(); }
        else if (ch === "\r" || ch === "\n") return done(items[idx]);
        else if (ch === "\x03" || ch === "\x04") return done(null);
      }
    };
    stdin.on("data", onKey);
  });
}
