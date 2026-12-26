// Runs inside a sidecar's container; tests/e2e/smoke.sh pipes it to node.
// Opens a persona's browser and loads a page in it, always the same persona:
// with `open` the browser stays open, for the container to be replaced
// under it, with `close` it is closed again.
//
// The page is this script's: it is the proxy of the context as well, and
// answers every request itself, so nothing leaves the container.
import { createServer } from "node:http";

const origin = `http://127.0.0.1:${process.env.SIDECAR_PORT ?? "8090"}`;
const token = process.env.SIDECAR_TOKEN ?? "";
const persona = "0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e";
const leave = process.argv[2] === "open";

async function call(method, path, body) {
  const response = await fetch(new URL(path, origin), {
    method,
    headers: {
      "x-kage-sidecar-token": token,
      ...(body === undefined ? {} : { "content-type": "application/json" }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(90_000),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`${method} ${path} answered ${response.status}: ${text}`);
  }
  return text === "" ? null : JSON.parse(text);
}

const site = createServer((_request, response) => {
  response.writeHead(200, { "content-type": "text/html" });
  response.end("<!doctype html><title>Reopened</title><p>a page");
});
await new Promise((resolve) => site.listen(0, "127.0.0.1", resolve));

const generated = await call("POST", "/v1/personas/generate", {
  seed: "ef".repeat(32),
  claimed_os: "linux",
  languages: ["en-GB", "en"],
  generator: process.env.ENGINE === "firefox" ? "camoufox-js" : null,
});
const opened = await call("POST", "/v1/contexts", {
  persona_id: persona,
  fingerprint: generated.fingerprint,
  proxy: {
    server: `http://127.0.0.1:${site.address().port}`,
    username: "smoke",
    password: "smoke-test-only",
  },
  locale: "en-GB",
  languages: ["en-GB", "en"],
  timezone: "Europe/London",
  geolocation: null,
  screen: generated.summary.screen,
  profile_dir: `personas/${persona}`,
});
const page = await call("POST", `/v1/contexts/${opened.context_id}/navigate`, {
  url: "http://reopened.kage.test/",
  wait: { until: "load" },
  capture: {
    dom: false,
    raw: false,
    xhr: null,
    console: false,
    screenshot: null,
    pdf: null,
  },
});
if (page.error !== null || page.title !== "Reopened") {
  throw new Error(`the page did not come: ${JSON.stringify(page.error)}`);
}
if (!leave) {
  await call("DELETE", `/v1/contexts/${opened.context_id}`);
}
process.stdout.write(
  `the persona read a page${leave ? ", and its browser is still open" : ""}\n`,
);
process.exit(0);
