// The one page a person sees from the install service: why a sign-in step
// was refused. The message may hold the install's machine name, the one string
// a registrant chooses, so everything is escaped.

export function escapeHtml(value) {
  return String(value).replace(
    /[&<>"']/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
  );
}

export function page(message, status) {
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Narwhal sign-in</title>
<style>
body { font: 16px/1.5 system-ui, sans-serif; max-width: 34rem; margin: 15vh auto; padding: 0 1.5rem; color: #1b2733; background: #f7f9fb; }
h1 { font-size: 1.25rem; }
@media (prefers-color-scheme: dark) { body { color: #e3e9ef; background: #10171e; } }
</style>
</head>
<body>
<h1>Narwhal couldn't finish this sign-in</h1>
<p>${escapeHtml(message)}</p>
</body>
</html>
`;
  return new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      "x-content-type-options": "nosniff",
    },
  });
}
