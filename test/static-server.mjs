// Tiny static file server for installer tests.
import { createServer } from "node:http";
import { createReadStream, existsSync } from "node:fs";
import { join } from "node:path";

const root = process.argv[2];
const port = Number(process.argv[3] || 8899);
createServer((req, res) => {
  const name = decodeURIComponent(req.url.split("?")[0]).replace(/^\/+/, "");
  const file = join(root, name);
  if (!name || !existsSync(file)) {
    res.writeHead(404);
    res.end("not found");
    return;
  }
  res.writeHead(200, { "content-type": "application/octet-stream" });
  createReadStream(file).pipe(res);
}).listen(port, "127.0.0.1", () => console.log(`serving ${root} on ${port}`));
