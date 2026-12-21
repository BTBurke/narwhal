// The site Worker on narwhal.at (the apex only): the docs and the other static
// files from the assets directory (built by scripts/site-build.sh), and the
// releases under /download/ from the R2 bucket. It replaces the alpha VPS's
// Caddy site (docs/deploying.md). Nothing here logs requests.
//
// It runs before the assets for every request, so the cache headers are all
// set here, in one place:
//   /download/vX/...            a release's files never change: immutable
//   /download/, LATEST, latest  move between releases: 5 minutes
//   /docs/_astro/*              named by content: immutable
//   everything else             5 minutes

const REPOSITORY = "https://tangled.org/rtw.run/narwhal";
const FRESH = "public, max-age=300";
const IMMUTABLE = "public, max-age=31536000, immutable";

const TYPES = {
  ".tar.gz": "application/gzip",
  ".dmg": "application/x-apple-diskimage",
  ".zip": "application/zip",
  ".json": "application/json",
  ".sig": "application/octet-stream",
};

export default {
  async fetch(request, env) {
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response("Method not allowed\n", { status: 405, headers: { allow: "GET, HEAD" } });
    }
    const url = new URL(request.url);
    const path = url.pathname;
    if (path === "/download") return redirect(url, "/download/", 308);
    if (path.startsWith("/download/")) return download(request, env, url, path.slice("/download/".length));
    return asset(request, env, url, path);
  },
};

// --- Static files: docs, install.sh, robots.txt, og.png ---------------------

async function asset(request, env, url, path) {
  const response = await env.ASSETS.fetch(request);
  if (response.status === 404) {
    if (path.startsWith("/docs/")) {
      const page = await env.ASSETS.fetch(new Request(new URL("/docs/404", url), request));
      return withHeaders(page, { "cache-control": "no-store" }, 404);
    }
    // No home page yet: the canonical repository.
    return redirect(url, REPOSITORY, 302);
  }
  if (response.status !== 200 && response.status !== 304) return response;
  const headers = { "cache-control": path.startsWith("/docs/_astro/") ? IMMUTABLE : FRESH };
  // Plain text, so a browser shows the script instead of downloading it.
  if (path === "/install.sh") headers["content-type"] = "text/plain; charset=utf-8";
  return withHeaders(response, headers);
}

// --- Releases from R2 ---------------------------------------------------------

async function download(request, env, url, rest) {
  if (rest.includes("..") || rest.includes("//") || rest.startsWith("/")) return notFound();

  if (rest === "") return listing(env, "download/", "/download/");

  // The newest release: LATEST names it (written last by release-publish).
  if (rest === "LATEST") return object(request, env, "download/LATEST", FRESH, "text/plain; charset=utf-8");
  if (rest === "latest" || rest.startsWith("latest/")) {
    const latest = await env.RELEASES.get("download/LATEST");
    if (!latest) return notFound();
    const tag = (await latest.text()).trim();
    if (!/^v[0-9A-Za-z.+-]+$/.test(tag)) return notFound();
    const target = `/download/${tag}/${rest.slice("latest".length).replace(/^\//, "")}`;
    return redirect(url, target, 302, FRESH);
  }

  const match = rest.match(/^(v[0-9A-Za-z.+-]+)(\/(.*))?$/);
  if (!match) return notFound();
  const [, tag, slash, file] = match;
  if (!slash) return redirect(url, `/download/${tag}/`, 308);
  if (file === "") return listing(env, `download/${tag}/`, `/download/${tag}/`);
  if (file.includes("/")) return notFound();
  return object(request, env, `download/${tag}/${file}`, IMMUTABLE, typeOf(file));
}

async function object(request, env, key, cacheControl, contentType) {
  const ranged = request.headers.has("range");
  const options = {};
  if (ranged) options.range = request.headers;
  // Conditions spelled out: R2 refuses some clients' raw headers as onlyIf.
  const inm = request.headers.get("if-none-match");
  const ims = request.headers.get("if-modified-since");
  if (inm) options.onlyIf = { etagDoesNotMatch: inm.replace(/^W\//, "").replace(/"/g, "") };
  else if (ims && !Number.isNaN(Date.parse(ims))) options.onlyIf = { uploadedAfter: new Date(ims) };
  const found = await env.RELEASES.get(key, options);
  if (found === null) return notFound();
  const headers = new Headers({
    "content-type": contentType,
    "cache-control": cacheControl,
    etag: found.httpEtag,
    "last-modified": found.uploaded.toUTCString(),
    "accept-ranges": "bytes",
  });
  // A failed precondition (If-None-Match, If-Modified-Since) comes back without a body.
  if (!("body" in found)) return new Response(null, { status: 304, headers });
  if (ranged && found.range) {
    const { offset = 0, length = found.size - offset } = found.range;
    headers.set("content-range", `bytes ${offset}-${offset + length - 1}/${found.size}`);
    headers.set("content-length", String(length));
    return new Response(request.method === "HEAD" ? null : found.body, { status: 206, headers });
  }
  headers.set("content-length", String(found.size));
  return new Response(request.method === "HEAD" ? null : found.body, { headers });
}

// A plain index, like the old server's: folders first, newest version first.
async function listing(env, prefix, urlPath) {
  const folders = [];
  const files = [];
  let cursor;
  do {
    const page = await env.RELEASES.list({ prefix, delimiter: "/", cursor });
    for (const p of page.delimitedPrefixes) folders.push(p.slice(prefix.length));
    for (const o of page.objects) files.push({ name: o.key.slice(prefix.length), size: o.size });
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
  if (folders.length === 0 && files.length === 0) return notFound();
  folders.sort((a, b) => b.localeCompare(a, "en", { numeric: true }));
  files.sort((a, b) => a.name.localeCompare(b.name));
  const rows = [
    ...(urlPath === "/download/" ? [] : [`<li><a href="../">../</a></li>`]),
    ...folders.map((f) => `<li><a href="${escape(f)}">${escape(f)}</a></li>`),
    ...files.map((f) => `<li><a href="${escape(f.name)}">${escape(f.name)}</a> <span>${size(f.size)}</span></li>`),
  ];
  const html = `<!doctype html>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>Narwhal: ${escape(urlPath)}</title>
<style>body{font:16px/1.6 system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem}li{list-style:none}span{color:#777;margin-left:.5rem}</style>
<h1>${escape(urlPath)}</h1>
<p>Install with <code>curl -fsSL https://narwhal.at/install.sh | bash</code>. Docs: <a href="/docs/">narwhal.at/docs</a>.</p>
<ul>
${rows.join("\n")}
</ul>
`;
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8", "cache-control": FRESH } });
}

// --- Helpers ------------------------------------------------------------------

function typeOf(name) {
  for (const [ext, type] of Object.entries(TYPES)) if (name.endsWith(ext)) return type;
  if (name === "SHA256SUMS") return "text/plain; charset=utf-8";
  return "application/octet-stream";
}

function size(bytes) {
  return bytes >= 1e6 ? `${(bytes / 1e6).toFixed(1)} MB` : bytes >= 1e3 ? `${(bytes / 1e3).toFixed(1)} kB` : `${bytes} B`;
}

function escape(text) {
  return text.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

function redirect(url, location, status, cacheControl) {
  const headers = { location: new URL(location, url).toString() };
  if (cacheControl) headers["cache-control"] = cacheControl;
  return new Response(null, { status, headers });
}

function notFound() {
  return new Response("Not found\n", { status: 404, headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });
}

function withHeaders(response, headers, status) {
  const out = new Response(response.body, { status: status ?? response.status, headers: response.headers });
  for (const [name, value] of Object.entries(headers)) out.headers.set(name, value);
  return out;
}
