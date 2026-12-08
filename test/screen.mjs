// The screens the user actually sees. Drives the release binary inside a real
// console (ConPTY) and replays the escape sequences onto a virtual screen, so
// "typing spams the terminal" is a test failure and not something to eyeball.
// Run: node test/screen.mjs
import { createServer } from "node:http";
import { mkdtempSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
let pty;
try {
  pty = require("node-pty");
} catch {
  console.log("skip — screen: node-pty not installed (npm i -D node-pty)");
  process.exit(0);
}

const bin = new URL("../target/release/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const home = mkdtempSync(join(tmpdir(), "zcp-screen-"));

const events = (list) => list.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
const answer = (t) =>
  events([
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: t } },
    { type: "message_stop" },
  ]);

let turn = 0;
const server = createServer((req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(answer(`reply ${++turn} ok`));
  });
});
await new Promise((r) => server.listen(0, r));
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    provider: "p",
    model: "m",
    providers: { p: { type: "anthropic", baseUrl: `http://127.0.0.1:${server.address().port}`, apiKey: "k" } },
  }),
);

/// Double-width characters: CJK, kana, Hangul, fullwidth forms, emoji.
const WIDE =
  /[\u1100-\u115F\u2E80-\u303E\u3041-\u33FF\u3400-\u4DBF\u4E00-\u9FFF\uA000-\uA4CF\uAC00-\uD7A3\uF900-\uFAFF\uFE30-\uFE6F\uFF00-\uFF60\uFFE0-\uFFE6]|[\u{1F300}-\u{1F64F}]|[\u{1F680}-\u{1F6FF}]|[\u{1F900}-\u{1F9FF}]|[\u{1FA70}-\u{1FAFF}]/u;

/// Just enough terminal: CR, LF, CUU, CUD, CHA, CUP, EL, ECH, ED.
function screen(bytes, rows = 24, cols = 80) {
  const grid = Array.from({ length: rows }, () => Array(cols).fill(" "));
  let r = 0,
    c = 0,
    scrolls = 0;
  const b = [...bytes];
  for (let i = 0; i < b.length; ) {
    const ch = b[i];
    if (ch === "\r") {
      c = 0;
      i++;
      continue;
    }
    if (ch === "\n") {
      if (r + 1 >= rows) {
        scrolls++;
        grid.shift();
        grid.push(Array(cols).fill(" "));
      } else r++;
      i++;
      continue;
    }
    if (ch === "\x1b") {
      if (b[i + 1] === "]") {
        let j = i + 2;
        while (j < b.length && b[j] !== "\x07") j++;
        i = j + 1;
        continue;
      }
      if (b[i + 1] === "[") {
        let j = i + 2,
          num = "";
        while (j < b.length && /[0-9;?]/.test(b[j])) {
          if (b[j] !== "?") num += b[j];
          j++;
        }
        const cmd = b[j];
        const parts = num.split(";").map((x) => parseInt(x) || 1);
        const n = parseInt(num) || 1;
        if (cmd === "A") r = Math.max(0, r - n);
        else if (cmd === "B") r = Math.min(rows - 1, r + n);
        else if (cmd === "C") c = Math.min(cols - 1, c + n);
        else if (cmd === "D") c = Math.max(0, c - n);
        else if (cmd === "G") c = Math.min(cols - 1, n - 1);
        else if (cmd === "H") {
          r = Math.min(rows - 1, parts[0] - 1);
          c = Math.min(cols - 1, (parts[1] || 1) - 1);
        } else if (cmd === "K") for (let k = c; k < cols; k++) grid[r][k] = " ";
        else if (cmd === "X") for (let k = c; k < Math.min(cols, c + n); k++) grid[r][k] = " ";
 else if (cmd === "J") {
 // 0 or missing: cursor to end of screen. 2: the whole screen.
 if (Number(num || 0) === 2) for (const row of grid) row.fill(" ");
 else {
 for (let k = c; k < cols; k++) grid[r][k] = " ";
 for (let rr = r + 1; rr < rows; rr++) grid[rr].fill(" ");
 }
 }
        i = j + 1;
        continue;
      }
      i += 2;
      continue;
    }
    if (ch === "\x07" || (ch < " " && ch !== "\t")) {
      i++;
      continue;
    }
 if (c >= cols) {
 // a real terminal wraps; clamping hides rows that are too long
 if (r + 1 >= rows) {
 scrolls++;
 grid.shift();
 grid.push(Array(cols).fill(" "));
 } else r++;
 c = 0;
 }
 grid[r][c] = ch;
 // wide characters occupy two columns; the terminal advances by two
 c += WIDE.test(ch)? 2: 1;
    i++;
  }
  return { scrolls, lines: grid.map((row) => row.join("").replace(/\s+$/, "")) };
}

/// Run the binary in a console, send keys one at a time, return what it painted.
function drive(keys, { rows = 24, cols = 80, settle = 1400, exit = true, after } = {}) {
  return new Promise((resolve) => {
    const p = pty.spawn(bin, [], {
      cwd: home,
      cols,
      rows,
      env: { ...process.env, ZCUSCODE_HOME: home, ANTHROPIC_API_KEY: "k" },
    });
    let out = "";
    p.onData((d) => (out += d));
    const done = () => {
      try {
        p.kill();
      } catch {}
      resolve(out);
    };
    p.onExit(done);
    (async () => {
      await new Promise((r) => setTimeout(r, settle));
      for (const k of keys) {
        p.write(k);
        await new Promise((r) => setTimeout(r, 170));
      }
 if (after) await after(p, () => out);
      await new Promise((r) => setTimeout(r, 800));
      // Snapshot the screen while the session is still live; ctrl-d would clear
      // the prompt and we would be photographing the goodbye instead.
      if (exit) {
        p.write("\x04");
        await new Promise((r) => setTimeout(r, 500));
      }
      done();
    })();
    setTimeout(done, 20000);
  });
}

// --- typing never scrolls, on a tall and on a short terminal ----------------
for (const rows of [24, 8]) {
  const out = await drive([..."/model"], { rows, exit: false });
  const { scrolls, lines } = screen(out, rows);
  // The banner paints once; after that nothing may push the screen.
  assert.ok(scrolls <= 1, `typing must not scroll (rows=${rows}); saw ${scrolls}`);
  const box = lines.filter((l) => l.includes("❯"));
  assert.ok(box.length >= 1, "the prompt is on screen");
  const all = lines.join("\n");
  assert.match(all, /❯/, "the prompt is on screen");
  assert.match(all, /model/, "the typed text is on screen");
  // exactly one box: one top rule, one footer
  assert.equal(lines.filter((l) => l.startsWith("╭")).length, 1, "one box, not a stack");
  assert.equal(lines.filter((l) => l.startsWith("╰")).length, 1, "one footer, not a stack");
}

// --- a full turn: the answer must be visible and the box must not creep ----
{
  const out = await drive([..."hello"].concat("\r"), { rows: 24, exit: false });
  const { scrolls, lines } = screen(out, 24);
  const text = lines.join("\n");
  assert.equal(scrolls, 0, "a turn must not scroll");
  assert.match(text, /❯ hello/, "the question is echoed once");
  assert.match(text, /reply 1 ok/, "the answer reached the screen");
  assert.equal(lines.filter((l) => l.startsWith("╭")).length, 1, "one box, not a stack");
}

// --- two turns in a row must not pile boxes or banners -------------------
{
  const out = await drive([..."one", "\r", ..."two", "\r"], { rows: 40, exit: false });
  const { scrolls, lines } = screen(out, 40);
  const text = lines.join("\n");
  assert.equal(scrolls, 0, "two turns must not scroll");
  assert.equal(lines.filter((l) => l.startsWith("╭")).length, 1, "still one box");
  const asked = lines.filter((l) => l.startsWith("❯ "));
  assert.deepEqual(asked, ["❯ one", "❯ two"], "each question echoed once");
  // the fake provider numbers its replies, and earlier blocks used some up
  assert.equal((text.match(/reply \d+ ok/g) || []).length, 2, "both answers are on screen");
  assert.equal((text.match(/zcuscode 0\./g) || []).length, 1, "the banner prints once");
}

// --- wide characters must not break the border --------------------------
for (const [name, keys] of [
  ["cjk", [..."日本語のテスト"]],
  ["emoji", [..."hello 🚀🚀"]],
]) {
  const out = await drive(keys, { rows: 24, exit: false });
  const { lines } = screen(out, 24);
  const row = lines.find((l) => l.includes("❯") && l.startsWith("│"));
  assert.ok(row, `${name}: the input row is on screen`);
  assert.ok(row.endsWith("│"), `${name}: the right border is not pushed off (got ${JSON.stringify(row)})`);
  // the row is read off a fixed-width grid: one cell per column, with the
  // second cell of a wide character left blank
  // count cells, not UTF-16 code units: an emoji is one cell but two units
  assert.equal([...row].length, 80, `${name}: border spans the terminal (${JSON.stringify(row)})`);
}

// --- a line of wide characters longer than the box must not overflow ------
{
 // 140 CJK chars: the old trim counted characters, not columns, so it kept
 // 74 wide characters — 148 columns — and pushed the border off screen.
 const out = await drive(["日".repeat(140)], { rows: 24, exit: false, settle: 2000 });
 const { lines } = screen(out, 24);
 const row = lines.find((l) => l.includes("❯") && l.startsWith("│"));
 assert.ok(row, "the input row is on screen");
 assert.equal([...row].length, 80, `wide input stays inside the box (${JSON.stringify(row)})`);
 assert.ok(row.endsWith("│"), "the right border survives wide input");
}

// --- Home after a trimmed line must not panic ------------------------------
{
 // the trim pushes `start` past the cursor; slicing buf[start..cur] then
 // panicked with "slice index starts at 38 but ends at 0".
 // one write for the 140 chars: typing them at 170ms each outlives the
 // harness timeout and the Home would never be sent.
 const out = await drive(["日".repeat(140), "\x1b[H"], { rows: 24, exit: false, settle: 2000 });
 assert.ok(!out.includes("panicked"), "Home on a trimmed line must not panic");
 const { lines } = screen(out, 24);
 const row = lines.find((l) => l.includes("❯") && l.startsWith("│"));
 assert.ok(row && row.endsWith("│"), "the box is intact after Home");
}

// --- a big paste must not scroll either -----------------------------------
{
  // one write, the way a terminal delivers a paste: 300 chars at once
  const out = await drive(["a".repeat(300)], { rows: 24, exit: false, settle: 2000 });
  const { scrolls, lines } = screen(out, 24);
  assert.equal(scrolls, 0, "a paste must not scroll");
  const row = lines.find((l) => l.includes("❯") && l.startsWith("│"));
  assert.ok(row.endsWith("│"), "the border survives a long paste");
  assert.equal(lines.filter((l) => l.startsWith("╭")).length, 1, "still one box after a paste");
}

// --- esc clears the line and repaints ------------------------------------
{
  const out = await drive([..."abc", "\x1b"], { rows: 24, exit: false });
  const { lines } = screen(out, 24);
  const row = lines.find((l) => l.includes("❯") && l.startsWith("│"));
  assert.match(row, /❯\s*│/, `esc must clear the drawn line (got ${JSON.stringify(row)})`);
}

server.close();
// --- resizing the window must repaint at the new width --------------------
{
 // conpty replays the old screen on a resize, so the check cannot be what is
 // on the grid. It is whether we painted a box of the new width ourselves,
 // with no keystroke to prompt us.
 let mark = 0;
 const out = await drive([..."hello"], {
 rows: 24,
 exit: false,
 after: async (p, sofar) => {
 await new Promise((r) => setTimeout(r, 300));
 mark = sofar().length;
 p.resize(40, 24);
 await new Promise((r) => setTimeout(r, 900));
 },
 });
 const seg = out.slice(mark);
 assert.ok(
 seg.includes("─".repeat(38)),
 "a 40-wide box is painted on resize, without a keystroke",
 );
}

console.log("ok — screen: typing never scrolls, one box, the answer is visible");
