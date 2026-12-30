import { realpath, stat } from "node:fs/promises";
import { resolve, sep } from "node:path";

const root = await realpath("tmp/mdbook");
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: Number(process.argv[2]),
  async fetch(request) {
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response(null, { status: 405, headers: { Allow: "GET, HEAD" } });
    }
    const url = new URL(request.url);
    if (url.pathname.endsWith("/")) url.pathname += "index.html";
    try {
      const path = resolve(root, `.${decodeURIComponent(url.pathname)}`);
      if (!path.startsWith(root + sep)) return new Response(null, { status: 404 });
      const file = await realpath(path);
      if (!file.startsWith(root + sep)) return new Response(null, { status: 404 });
      if ((await stat(file)).isDirectory()) {
        url.pathname += "/";
        return Response.redirect(url, 301);
      }
      return new Response(Bun.file(file));
    } catch (error) {
      if (error instanceof URIError || error.code === "ERR_INVALID_ARG_VALUE") {
        return new Response(null, { status: 400 });
      }
      if (error.code === "ENOENT" || error.code === "ENOTDIR") {
        return new Response(null, { status: 404 });
      }
      throw error;
    }
  },
});
console.log(`Serving the handbook at ${server.url}`);
