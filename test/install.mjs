// Installer e2e: pack the release binary, serve it, run `curl | sh` into a temp HOME,
// then invoke the installed binary. Run after `cargo build --release`.
import { createServer } from "node:http";
import { createReadStream, existsSync, mkdtempSync, copyFileSync, writeFileSync, rmSync } from "node:fs";
import { execFileSync, spawn } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const root = new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const bin = join(root, "target/release/zcuscode.exe");
assert.ok(existsSync(bin), `cargo build --release first (missing ${bin})`);

const dist = mkdtempSync(join(tmpdir(), "zcd-dist-"));
const home = mkdtempSync(join(tmpdir(), "zcd-home-"));
copyFileSync(bin, join(dist, "zcuscode.exe"));
copyFileSync(join(root, "install.sh"), join(dist, "install.sh"));
// cwd + bare names: MSYS tar reads "C:" as a remote host otherwise
execFileSync("tar", ["-czf", "zcuscode-x86_64-pc-windows-msvc.tar.gz", "zcuscode.exe"], { cwd: dist });

const server = createServer((req, res) => {
  const file = join(dist, decodeURIComponent(req.url.split("?")[0]).replace(/^\/+/, ""));
  if (!existsSync(file)) {
    res.writeHead(404);
    res.end();
    return;
  }
  res.writeHead(200);
  createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;

// point the installer at the local server
const script = execFileSync("sed", ["-e", `s#https://github.com/USER/zcuscode/releases/latest/download#http://127.0.0.1:${port}#`, join(dist, "install.sh")], { encoding: "utf8" });
writeFileSync(join(dist, "install.sh"), script);

const installDir = join(home, ".local", "bin");
const out = await new Promise((resolve) => {
  const sh = spawn("sh", [], {
    env: { ...process.env, HOME: home, ZCUSCODE_DIR: installDir },
  });
  let stdout = "", stderr = "";
  sh.stdout.on("data", (d) => (stdout += d));
  sh.stderr.on("data", (d) => (stderr += d));
  sh.stdin.end(script);
  sh.on("close", (status) => resolve({ status, stdout, stderr }));
});

assert.equal(out.status, 0, `installer failed: ${out.stderr}`);
assert.match(out.stdout, /downloading .*zcuscode-x86_64-pc-windows-msvc\.tar\.gz/);
assert.match(out.stdout, /installed .*zcuscode\.exe/);

const installed = join(installDir, "zcuscode.exe");
assert.ok(existsSync(installed), "binary not installed");

// invoke it
const version = execFileSync(installed, ["--version"], { encoding: "utf8" }).trim();
assert.match(version, /^\d+\.\d+\.\d+$/);
const models = execFileSync(installed, ["--models"], { encoding: "utf8", env: { ...process.env, ZCUSCODE_HOME: home } });
assert.match(models, /anthropic/);
assert.match(models, /ollama/);

// a second run must overwrite cleanly
const again = await new Promise((resolve) => {
  const sh = spawn("sh", [], { env: { ...process.env, HOME: home, ZCUSCODE_DIR: installDir } });
  let stdout = "";
  sh.stdout.on("data", (d) => (stdout += d));
  sh.stdin.end(script);
  sh.on("close", (status) => resolve({ status, stdout }));
});
assert.equal(again.status, 0);
assert.ok(existsSync(installed));

server.close();
rmSync(dist, { recursive: true, force: true });
console.log("ok — installer: curl|sh downloads, installs, binary runs, reinstall overwrites");
