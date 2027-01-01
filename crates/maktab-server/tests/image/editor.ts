// The editor as a regional server hosts it: the real application, the real API and the real
// sockets on one origin with TLS. crates/maktab-server/tests/image/editor.sh starts the server.
import test from "node:test";
import { strict as assert } from "node:assert";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { request as ask } from "node:http";
import { createServer } from "node:https";
import { join } from "node:path";
import { chromium } from "playwright";
import type { Page } from "playwright";
import { STRICT_CSP } from "../../../../workers/edge-gateway/src/shell.ts";
import { session, type Name } from "./editor-seed.ts";

const HOST = "eu.maktab.qa.hamzalabs.dev", ORIGIN = "https://" + HOST;
const SAVED = ["Saved", "تم الحفظ"];

/** The proxy that a region has in front: TLS ends here, and nothing else is changed. */
async function front() {
  const certs = process.env.MAKTAB_TEST_CERTS;
  if (!certs) throw Error("Started by crates/maktab-server/tests/image/editor.sh");
  const to = (req: any) => ask({ host: "127.0.0.1", port: 8080, method: req.method, path: req.url, headers: req.headers });
  const server = createServer({ key: readFileSync(join(certs, "front.key")), cert: readFileSync(join(certs, "front.crt")) }, (req, res) => {
    const up = to(req);
    up.on("response", answer => { res.writeHead(answer.statusCode!, answer.rawHeaders); answer.pipe(res); });
    up.on("error", () => res.destroy());
    req.pipe(up);
  });
  server.on("upgrade", (req, socket) => {
    const up = to(req), raw = (answer: any) => {
      let head = `HTTP/1.1 ${answer.statusCode} ${answer.statusMessage}\r\n`;
      for (let i = 0; i < answer.rawHeaders.length; i += 2) head += answer.rawHeaders[i] + ": " + answer.rawHeaders[i + 1] + "\r\n";
      return head + "\r\n";
    };
    up.on("upgrade", (answer, upstream, first) => {
      socket.write(raw(answer));
      socket.write(first);
      upstream.pipe(socket).pipe(upstream);
      for (const end of [upstream, socket]) end.on("error", () => { upstream.destroy(); socket.destroy(); });
    });
    up.on("response", answer => { socket.write(raw(answer)); answer.pipe(socket); });
    up.on("error", () => socket.destroy());
    up.end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return { port: (server.address() as any).port as number, close: () => { server.closeAllConnections(); server.close(); } };
}

const fields = (page: Page) => page.locator(".live-text > .live-words > textarea");
const texts = (page: Page) => fields(page).evaluateAll(areas => areas.map(area => (area as HTMLTextAreaElement).value));
const saved = (page: Page) => page.waitForFunction(words => words.includes(document.querySelector("dialog output")?.textContent!), SAVED);
async function shows(page: Page, want: string[]) {
  let seen: string[] = [];
  for (let i = 0; i < 200; i++) {
    seen = await texts(page);
    if (JSON.stringify(seen) === JSON.stringify(want)) return;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.deepEqual(seen, want);
}
/** What the panel itself does, for the parts of it that other tests press. */
const post = (page: Page, path: string, body: unknown) => page.evaluate(async ([path, body]) => {
  const res = await fetch(path as string, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  return { status: res.status, body: await res.json() };
}, [path, body] as const);

test("chromium: the editor of a region, its API and its sockets are one origin", async t => {
  const proxy = await front();
  const browser = await chromium.launch({ args: [`--host-resolver-rules=MAP ${HOST}:443 127.0.0.1:${proxy.port}`] });
  t.after(async () => { await browser.close(); proxy.close(); });
  const wrong: string[] = [], sockets: string[] = [];
  const person = async (name?: Name) => {
    const context = await browser.newContext({ locale: "en-US", viewport: { width: 1280, height: 800 }, ignoreHTTPSErrors: true });
    if (name) await context.addCookies([{ name: "__Host-maktab_session", value: session(name), url: ORIGIN, secure: true, httpOnly: true, sameSite: "Lax" }]);
    const page = await context.newPage();
    page.setDefaultTimeout(30000);
    page.on("pageerror", error => wrong.push(error.message));
    page.on("console", message => { if (/Content.Security.Policy|refused to/i.test(message.text())) wrong.push(message.text()); });
    page.on("request", req => { if (/^(https?|wss?):/.test(req.url()) && new URL(req.url()).origin !== ORIGIN) wrong.push("another origin: " + req.url()); });
    page.on("websocket", ws => sockets.push(ws.url()));
    return page;
  };
  const open = async (page: Page, path: string) => {
    const response = await page.goto(ORIGIN + path);
    await page.locator("#main-workspace").waitFor();
    return response!;
  };

  // Nobody has to sign in for the editor itself, and it keeps the policy of the preview.
  const guest = await person();
  const first = await open(guest, "/");
  assert.equal(first.status(), 200);
  assert.equal(first.headers()["content-security-policy"], STRICT_CSP);
  assert.equal(first.headers()["set-cookie"], undefined);
  await guest.locator("#liveShare").waitFor();
  assert.equal(await guest.evaluate(async () => (await fetch("/v1/live")).status), 401);

  // The owner shares a file from the panel.
  const alice = await person("alice");
  await open(alice, "/");
  await alice.locator("#liveShare").click();
  await alice.locator('dialog input[type="file"]').setInputFiles({ name: "canary.txt", mimeType: "text/plain", buffer: Buffer.from("canary one\ncanary two") });
  await saved(alice);
  await shows(alice, ["canary one", "canary two"]);
  const id = /#live\/(.*)/.exec(alice.url())![1];
  const expires = Date.now() + 3600000;
  const invited = await post(alice, `/v1/live/${id}/invite`, { subject: "bob", role: "editor", expires });
  assert.equal(invited.status, 200);
  assert.equal(invited.body.url, `${ORIGIN}/#live/${id}`);

  // Two people write, each in their own browser, over the sockets of this origin.
  const bob = await person("bob");
  await open(bob, "/#live/" + id);
  await saved(bob);
  await shows(bob, ["canary one", "canary two"]);
  await fields(bob).first().fill("canary from bob");
  await shows(alice, ["canary from bob", "canary two"]);
  await fields(alice).nth(1).fill("canary from alice");
  await shows(bob, ["canary from bob", "canary from alice"]);
  await Promise.all([saved(alice), saved(bob)]);
  assert.ok(sockets.length >= 2 && sockets.every(url => url === `wss://${HOST}/v1/live/${id}/room`), sockets.join());

  // An edit that could not be sent is there again after a reload, and is sent then.
  await bob.evaluate(() => { WebSocket.prototype.send = () => {}; });
  await fields(bob).first().fill("canary kept");
  await bob.locator('output[data-state="local"]').waitFor();
  await bob.waitForResponse(res => res.request().method() === "PUT" && res.url().includes("/recovery/") && res.status() === 200);
  await bob.reload();
  await saved(bob);
  await shows(bob, ["canary kept", "canary from alice"]);
  await shows(alice, ["canary kept", "canary from alice"]);

  // A share link leads back to the editor with its secret in the fragment, and only to read.
  const link = await post(alice, `/v1/live/${id}/link`, { expires });
  assert.ok(link.body.url.startsWith(ORIGIN + "/s/"));
  await open(guest, link.body.url.slice(ORIGIN.length));
  await guest.getByRole("button", { name: "Open the shared document", exact: true }).click();
  await guest.getByText("canary from alice").or(fields(guest).nth(1)).first().waitFor();
  assert.ok(!guest.url().includes("#s/"));
  assert.equal(await guest.evaluate(async id => (await fetch(`/v1/live/${id}/checkpoint`)).status, id), 403);
  assert.equal(await guest.evaluate(async id => (await fetch(`/v1/live/${id}/recovery/key`, { method: "POST" })).status, id), 401);

  // Taking the right back closes the document at once.
  assert.equal((await post(alice, `/v1/live/${id}/revoke`, { subject: "bob" })).status, 200);
  await bob.waitForFunction(() => document.querySelector("dialog output")?.textContent === "No longer shared");
  assert.deepEqual(wrong, []);
});
