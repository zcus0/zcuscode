import { exec } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, writeFileSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import type { ToolDef } from "./providers.ts";

export type Tool = {
  def: ToolDef;
  run(input: any, ctx: { cwd: string; signal?: AbortSignal }): Promise<string>;
};

const ok = (o: any) => ({ schema: { type: "object", ...o } });
const MAX_OUT = 20000;
const clip = (s: string) => (s.length > MAX_OUT ? s.slice(0, MAX_OUT) + `\n... [truncated ${s.length - MAX_OUT} chars]` : s);

function globToRe(g: string) {
  let re = "";
  for (let i = 0; i < g.length; i++) {
    const c = g[i];
    if (c === "*" && g[i + 1] === "*") {
      if (g[i + 2] === "/") { re += "(?:.*/)?"; i += 2; }
      else { re += ".*"; i += 1; }
    } else if (c === "*") re += "[^/]*";
    else if (c === "?") re += "[^/]";
    else re += c.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  }
  return new RegExp("^" + re + "$");
}

// ponytail: no glob dep; handles *, **, ?. Add brace/extglob if real usage needs it.
export const tools: Tool[] = [
  {
    def: { name: "read", description: "Read a file. Returns numbered lines.", schema: { type: "object", properties: { path: { type: "string" }, offset: { type: "number" }, limit: { type: "number" } }, required: ["path"] } },
    async run({ path, offset = 1, limit = 2000 }, ctx) {
      const p = resolve(ctx.cwd, path);
      const lines = readFileSync(p, "utf8").split("\n");
      const start = Math.max(0, offset - 1);
      return clip(lines.slice(start, start + limit).map((l, i) => `${start + i + 1}\t${l}`).join("\n"));
    },
  },
  {
    def: { name: "write", description: "Create or overwrite a file.", schema: { type: "object", properties: { path: { type: "string" }, content: { type: "string" } }, required: ["path", "content"] } },
    async run({ path, content }, ctx) {
      const p = resolve(ctx.cwd, path);
      mkdirSync(dirname(p), { recursive: true });
      writeFileSync(p, content);
      return `wrote ${content.length} chars to ${path}`;
    },
  },
  {
    def: { name: "edit", description: "Replace an exact string in a file. old must be unique.", schema: { type: "object", properties: { path: { type: "string" }, old: { type: "string" }, new: { type: "string" } }, required: ["path", "old", "new"] } },
    async run({ path, old: a, new: b }, ctx) {
      const p = resolve(ctx.cwd, path);
      const s = readFileSync(p, "utf8");
      const n = s.split(a).length - 1;
      if (n !== 1) throw new Error(`old string found ${n} times in ${path}; must be exactly 1`);
      writeFileSync(p, s.replace(a, b));
      return `edited ${path}`;
    },
  },
  {
    def: { name: "bash", description: "Run a shell command in the project directory.", schema: { type: "object", properties: { command: { type: "string" }, timeout: { type: "number" } }, required: ["command"] } },
    run({ command, timeout = 120000 }, ctx) {
      return new Promise((res) => {
        exec(command, { cwd: ctx.cwd, timeout, maxBuffer: 10 * 1024 * 1024, windowsHide: true }, (err, stdout, stderr) => {
          const out = [stdout, stderr].filter(Boolean).join("\n").trimEnd();
          res(clip((err ? `exit ${err.code ?? 1}\n` : "") + (out || "(no output)")));
        });
      });
    },
  },
  {
    def: { name: "glob", description: "List files matching a glob pattern (e.g. **/*.ts).", schema: { type: "object", properties: { pattern: { type: "string" } }, required: ["pattern"] } },
    async run({ pattern }, ctx) {
      const re = globToRe(pattern.replace(/\\/g, "/"));
      const hits: string[] = [];
      const walk = (dir: string) => {
        for (const d of readdirSync(dir)) {
          if (d === ".git" || d === "node_modules") continue;
          const full = resolve(dir, d);
          const rel = full.slice(ctx.cwd.length + 1).replace(/\\/g, "/");
          if (statSync(full).isDirectory()) walk(full);
          else if (re.test(rel)) hits.push(rel);
        }
      };
      walk(ctx.cwd);
      return clip(hits.slice(0, 500).join("\n") || "(no matches)");
    },
  },
  {
    def: { name: "grep", description: "Search file contents with a JS regex.", schema: { type: "object", properties: { pattern: { type: "string" }, glob: { type: "string" } }, required: ["pattern"] } },
    async run({ pattern, glob }, ctx) {
      const re = new RegExp(pattern);
      const cre = glob ? globToRe(glob) : null;
      const hits: string[] = [];
      const walk = (dir: string) => {
        for (const d of readdirSync(dir)) {
          if (d === ".git" || d === "node_modules") continue;
          const full = resolve(dir, d);
          const rel = full.slice(ctx.cwd.length + 1).replace(/\\/g, "/");
          if (statSync(full).isDirectory()) { walk(full); continue; }
          if (cre && !cre.test(rel)) continue;
          let lines: string[];
          try { lines = readFileSync(full, "utf8").split("\n"); } catch { continue; }
          lines.forEach((l, i) => { if (re.test(l) && hits.length < 500) hits.push(`${rel}:${i + 1}: ${l.slice(0, 300)}`); });
        }
      };
      walk(ctx.cwd);
      return clip(hits.join("\n") || "(no matches)");
    },
  },
];

export const toolMap = new Map(tools.map((t) => [t.def.name, t]));
