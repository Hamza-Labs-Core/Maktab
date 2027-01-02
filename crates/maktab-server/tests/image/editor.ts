// The editor as a regional server hosts it: the real application, the real API and the real
// sockets on one origin with TLS. crates/maktab-server/tests/image/editor.sh starts the server.
import test, { type TestContext } from "node:test";
import { strict as assert } from "node:assert";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { request as ask } from "node:http";
import { createServer } from "node:https";
import { join } from "node:path";
import { chromium } from "playwright";
import type { BrowserContext, ConsoleMessage, Page, Request, Response } from "playwright";
import { STRICT_CSP } from "../../../../workers/edge-gateway/src/shell.ts";
import { region, session, type Name } from "./editor-seed.ts";

const HOST = `${region}.maktab.qa.hamzalabs.dev`, ORIGIN = "https://" + HOST;
const POLICY = /Content.Security.Policy|refused to/i;
const SAVED = ["Saved", "تم الحفظ"];

/** The proxy that a region has in front: TLS ends here, and nothing else is changed. */
async function front() {
  const certs = process.env.MAKTAB_TEST_CERTS;
  if (!certs) throw Error("Started by crates/maktab-server/tests/image/editor.sh");
  // Only counted. What a region cuts off here would otherwise look like a page that loads forever.
  const trouble = { upstreamErrors: 0, cutShort: 0 };
  const to = (req: any) => ask({ host: "127.0.0.1", port: 8080, method: req.method, path: req.url, headers: req.headers });
  const server = createServer({ key: readFileSync(join(certs, "front.key")), cert: readFileSync(join(certs, "front.crt")) }, (req, res) => {
    const up = to(req);
    up.on("response", answer => { res.writeHead(answer.statusCode!, answer.rawHeaders); answer.pipe(res); answer.on("close", () => { if (!answer.complete) trouble.cutShort++; }); });
    up.on("error", () => { trouble.upstreamErrors++; res.destroy(); });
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
  return { trouble, port: (server.address() as any).port as number, close: () => { server.closeAllConnections(); server.close(); } };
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
/** Waits until the server has this many copies of unsent edits of the person in front of a page. */
async function keeps(page: Page, id: string, want: number) {
  let seen = -1;
  for (let i = 0; i < 100 && seen !== want; i++) {
    if (i) await new Promise(resolve => setTimeout(resolve, 100));
    seen = await page.evaluate(async id => (await (await fetch(`/v1/live/${id}/recovery`)).json()).branches.length, id);
  }
  assert.equal(seen, want, "copies on the server");
}
/** What the panel itself does, for the parts of it that other tests press. */
const post = (page: Page, path: string, body: unknown) => page.evaluate(async ([path, body]) => {
  const res = await fetch(path as string, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  return { status: res.status, body: await res.json() };
}, [path, body] as const);

/** Renderer evaluation has no Playwright timeout. Only bound the optional diagnostics. */
async function bestEffort<T>(operation: Promise<T>): Promise<T | null> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      operation,
      new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), 1000); }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

/** Opens a page and waits for the editor in it. The workspace is only there once the launcher, the
 * manifest and the WASM have arrived and run, and nothing of that is tried twice. So a wait that
 * fails says how far it came, in counts and fixed words: no address, header, text or error message. */
async function start(page: Page, path: string, t: TestContext, trouble: object) {
  const tally = () => ({ asked: 0, finished: 0, failed: 0, ok: 0, redirect: 0, clientError: 0, serverError: 0 });
  const seen = { page: tally(), manifest: tally(), script: tally(), wasm: tally(), style: tally() };
  const state = { mainStatus: null as number | null, navigated: false, crashed: false, policyMessages: 0 };
  const errors = { TypeError: 0, SyntaxError: 0, CompileError: 0, LinkError: 0, RuntimeError: 0, other: 0 };
  const of = (req: Request) => {
    const { origin, pathname } = new URL(req.url()), type = req.resourceType();
    if (origin !== ORIGIN) return;
    if (type === "document") return seen.page;
    if (type === "script") return seen.script;
    if (type === "stylesheet") return seen.style;
    return pathname === "/manifest.json" ? seen.manifest : pathname.endsWith(".wasm") ? seen.wasm : undefined;
  };
  const requested = (req: Request) => { const one = of(req); if (one) one.asked++; };
  const finished = (req: Request) => { const one = of(req); if (one) one.finished++; };
  const failed = (req: Request) => { const one = of(req); if (one) one.failed++; };
  const answered = (res: Response) => {
    const one = of(res.request()), code = res.status();
    if (one) one[code < 300 ? "ok" : code < 400 ? "redirect" : code < 500 ? "clientError" : "serverError"]++;
  };
  const pageError = (error: Error) => { errors[Object.hasOwn(errors, error.name) ? error.name as keyof typeof errors : "other"]++; };
  const said = (message: ConsoleMessage) => { if (POLICY.test(message.text())) state.policyMessages++; };
  const crashed = () => { state.crashed = true; };
  page.on("request", requested).on("requestfinished", finished).on("requestfailed", failed).on("response", answered);
  page.on("pageerror", pageError).on("console", said).on("crash", crashed);
  try {
    const response = await page.goto(ORIGIN + path);
    state.navigated = true;
    state.mainStatus = response?.status() ?? null;
    await page.locator("#main-workspace").waitFor();
    return response!;
  } catch (error) {
    t.diagnostic("Editor start " + JSON.stringify({ ...state, errors }));
    t.diagnostic("Editor files " + JSON.stringify(seen));
    t.diagnostic("Test proxy since its start " + JSON.stringify(trouble));
    // Nothing here if the page does not answer within a second.
    t.diagnostic("Editor page " + JSON.stringify(await bestEffort(page.evaluate(() => {
      const all = document.querySelectorAll("#main-workspace"), box = all[0]?.getBoundingClientRect();
      return {
        ready: document.readyState, manifestRead: "maktabManifest" in globalThis, shareButton: !!document.querySelector("#liveShare"),
        workspaces: all.length, hasSize: !!box && box.width > 0 && box.height > 0,
        shown: !!all[0] && getComputedStyle(all[0]).visibility === "visible",
      };
    }))));
    throw error;
  } finally {
    page.off("request", requested).off("requestfinished", finished).off("requestfailed", failed).off("response", answered);
    page.off("pageerror", pageError).off("console", said).off("crash", crashed);
  }
}

/** The first click imports the panel before it asks for the account. Passive discovery can
 * swallow a network error, so distinguish that from a missed click or a failed import. */
async function openShare(page: Page, t: TestContext) {
  const account = ORIGIN + "/v1/live";
  const liveScript = (req: Request) => req.resourceType() === "script" && req.url().startsWith(ORIGIN + "/assets/live-");
  const seen = {
    clickCompleted: false, pageErrors: 0, scriptRequests: 0, scriptResponses: 0, scriptFinished: 0,
    scriptHttpErrors: 0, scriptFailures: 0, accountRequests: 0, accountFailures: 0,
  };
  const pageError = () => { seen.pageErrors++; };
  const requested = (req: Request) => {
    if (liveScript(req)) seen.scriptRequests++;
    if (req.url() === account && req.method() === "GET") seen.accountRequests++;
  };
  const finished = (req: Request) => { if (liveScript(req)) seen.scriptFinished++; };
  const failed = (req: Request) => {
    if (liveScript(req)) seen.scriptFailures++;
    if (req.url() === account && req.method() === "GET") seen.accountFailures++;
  };
  const answered = (res: Response) => {
    if (!liveScript(res.request())) return;
    seen.scriptResponses++;
    if (!res.ok()) seen.scriptHttpErrors++;
  };
  const setup = page.evaluateHandle(() => {
    let clickTarget = "none", fontsLoading = false;
    document.addEventListener("click", event => {
      clickTarget = event.target instanceof Element && event.target.closest("#liveShare") ? "share" : "other";
      fontsLoading = document.fonts.status === "loading";
    }, { capture: true, once: true });
    return () => ({
      clickTarget, fontsLoading,
      shareDisabled: document.querySelector<HTMLButtonElement>("#liveShare")?.disabled,
      panelOpen: !!document.querySelector("dialog.live-panel[open]"),
      formMounted: !!document.querySelector(".live-begin"),
    });
  });
  const probe = await bestEffort(setup);
  page.on("pageerror", pageError).on("request", requested).on("requestfailed", failed).on("response", answered);
  page.on("requestfinished", finished);
  try {
    const [response] = await Promise.all([
      page.waitForResponse(res => res.url() === account && res.request().method() === "GET"),
      page.locator("#liveShare").click().then(() => { seen.clickCompleted = true; }),
    ]);
    return response;
  } catch (error) {
    // No URLs, headers, page text or browser error messages in the diagnostic.
    t.diagnostic("First Share click " + JSON.stringify(seen));
    const panel = probe && await bestEffort(probe.evaluate(read => read()));
    t.diagnostic("Share panel " + JSON.stringify(panel));
    throw error;
  } finally {
    page.off("pageerror", pageError).off("request", requested).off("requestfailed", failed).off("response", answered);
    page.off("requestfinished", finished);
    // Attach cleanup to setup itself so even a handle arriving after the deadline is released.
    await bestEffort(setup.then(handle => handle.dispose()));
  }
}

test("chromium: the editor of a region, its API and its sockets are one origin", async t => {
  const proxy = await front();
  const browser = await chromium.launch({ args: [`--host-resolver-rules=MAP ${HOST}:443 127.0.0.1:${proxy.port}`] });
  t.after(async () => { await browser.close(); proxy.close(); });
  const wrong: string[] = [], sockets: string[] = [];
  /** Another tab of the same browser, watched like every other one. */
  const tab = async (context: BrowserContext) => {
    const page = await context.newPage();
    page.setDefaultTimeout(30000);
    page.on("pageerror", error => wrong.push(error.message));
    page.on("console", message => { if (POLICY.test(message.text())) wrong.push(message.text()); });
    page.on("request", req => { if (/^(https?|wss?):/.test(req.url()) && new URL(req.url()).origin !== ORIGIN) wrong.push("another origin: " + req.url()); });
    page.on("websocket", ws => sockets.push(ws.url()));
    return page;
  };
  const person = async (name?: Name) => {
    const context = await browser.newContext({ locale: "en-US", viewport: { width: 1280, height: 800 }, ignoreHTTPSErrors: true });
    if (name) await context.addCookies([{ name: "__Host-maktab_session", value: session(name), url: ORIGIN, secure: true, httpOnly: true, sameSite: "Lax" }]);
    return tab(context);
  };
  const open = (page: Page, path: string) => start(page, path, t, proxy.trouble);

  // Nobody has to sign in for the editor itself, and it keeps the policy of the preview.
  const guest = await person();
  const first = await open(guest, "/");
  assert.equal(first.status(), 200);
  assert.equal(first.headers()["content-security-policy"], STRICT_CSP);
  assert.equal(first.headers()["set-cookie"], undefined);
  await guest.locator("#liveShare").waitFor();
  assert.equal(await guest.evaluate(async () => (await fetch("/v1/live")).status), 401);

  // The regional API accepts only the visible model. Check the panel's actual exchange.
  const alice = await person("alice");
  await open(alice, "/");
  const uploads: string[] = [];
  alice.on("request", req => {
    if (req.url() === ORIGIN + "/v1/live" && req.method() === "POST") uploads.push(req.headers()["content-type"] + " " + req.headers()["live-actor"]);
  });
  const response = await openShare(alice, t);
  assert.equal(response.headers()["cache-control"], "no-store");
  const { account: name, ...known } = await response.json();
  assert.deepEqual(known, { subject: "alice", originalUploadFormats: [] });
  assert.match(name, /^[0-9a-f]{12}$/);
  assert.equal(response.headers()["live-actor"], name);
  await alice.getByText(/Only visible content is uploaded\.$/).waitFor();
  assert.equal(await alice.getByRole("checkbox", { name: /original file/i }).count(), 0);
  await alice.locator('dialog input[type="file"]').setInputFiles({ name: "canary.txt", mimeType: "text/plain", buffer: Buffer.from("canary one\ncanary two") });
  await saved(alice);
  assert.deepEqual(uploads, ["application/json " + name]);
  await shows(alice, ["canary one", "canary two"]);
  const id = /#live\/(.*)/.exec(alice.url())![1];
  const expires = Date.now() + 3600000;
  const invited = await post(alice, `/v1/live/${id}/invite`, { subject: "bob", role: "editor", expires });
  assert.equal(invited.status, 200);
  assert.equal(invited.body.url, `${ORIGIN}/#live/${id}`);

  // Two people write, each in their own browser, over the sockets of this origin.
  let bob = await person("bob");
  await open(bob, "/#live/" + id);
  await saved(bob);
  await shows(bob, ["canary one", "canary two"]);
  await fields(bob).first().fill("canary from bob");
  await shows(alice, ["canary from bob", "canary two"]);
  await fields(alice).nth(1).fill("canary from alice");
  await shows(bob, ["canary from bob", "canary from alice"]);
  await Promise.all([saved(alice), saved(bob)]);
  assert.ok(sockets.length >= 2 && sockets.every(url => /^[0-9a-f]{12}$/.test(url.split(`wss://${HOST}/v1/live/${id}/room?actor=`)[1])), sockets.join());

  // A request can say whom it is meant for. Nobody else is answered, and nothing is written.
  const meant = (page: Page, leaf: string, actor?: string, body?: unknown) => page.evaluate(async ([path, actor, body]) => {
    const res = await fetch(path as string, { method: body ? "POST" : "GET", body: body ? JSON.stringify(body) : undefined,
      headers: { "content-type": "application/json", ...actor ? { "live-actor": actor as string } : {} } });
    return { status: res.status, actor: res.headers.get("live-actor"), body: await res.json() };
  }, [`/v1/live/${id}/${leaf}`, actor, body] as const);
  const [hers, his] = [await meant(alice, "room"), await meant(bob, "room")];
  assert.deepEqual([hers.body.bound, hers.body.actor, his.body.bound], [hers.actor, hers.actor, his.actor]);
  assert.notEqual(hers.actor, his.actor);
  const target = (await meant(alice, "projection")).body.nodes[0].id;
  const note = { id: crypto.randomUUID(), kind: "comment", text: "canary note", anchor: { target, start: 0, end: 3 } };
  const other = await meant(bob, "comments", hers.actor!, note);
  assert.deepEqual([other.status, other.body.error, other.actor], [412, "actor", his.actor]);
  assert.equal((await meant(guest, "comments", hers.actor!, note)).status, 401);
  assert.deepEqual((await meant(alice, "projection")).body.threads, []);
  const nobody = await meant(guest, "room");
  assert.deepEqual([nobody.status, nobody.actor], [403, null]);
  assert.equal((await meant(bob, "room", his.actor!)).status, 200);

  // An edit that could not be sent is kept on the server. Nothing of the edits before is left
  // there, so the next copy that arrives is the one of this edit.
  await keeps(bob, id, 0);
  await bob.evaluate(() => { WebSocket.prototype.send = () => {}; });
  const copied = bob.waitForResponse(res => res.request().method() === "PUT" && res.url().includes(`/v1/live/${id}/recovery/`));
  await fields(bob).first().fill("canary kept");
  await bob.locator('output[data-state="local"]').waitFor();
  const copy = await copied;
  assert.equal(copy.status(), 200);
  const browsing = bob.context();
  await bob.close();
  // The browser loses the edit itself and has only its key left. The page that does this runs
  // nothing of the editor, which would take the copy for one that is not needed any more.
  const bare = await browsing.newPage();
  await bare.goto(ORIGIN + "/manifest.json");
  const lost = await bare.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const opening = indexedDB.open("maktab-live");
      opening.onsuccess = () => resolve(opening.result);
      opening.onerror = () => reject(opening.error);
    });
    const pending = ["edits", "branches", "meta"];
    const tx = db.transaction([...pending, "devices"], "readwrite");
    const count = (name: string) => tx.objectStore(name).count();
    const before = count("edits");
    for (const name of pending) tx.objectStore(name).clear();
    const after = pending.map(count), devices = count("devices");
    await new Promise<void>((resolve, reject) => { tx.oncomplete = () => resolve(); tx.onabort = () => reject(tx.error); });
    db.close();
    return { before: before.result, after: after.map(left => left.result), devices: devices.result };
  });
  assert.ok(lost.before > 0, "the edit was in the browser");
  assert.deepEqual([lost.after, lost.devices], [[0, 0, 0], 1]);
  await keeps(bare, id, 1);
  await bare.close();
  assert.deepEqual(await texts(alice), ["canary from bob", "canary from alice"], "it was not sent");
  // So it can only come back from the server. Then it is sent, and the copy goes.
  bob = await tab(browsing);
  const fetched = bob.waitForResponse(res => res.request().method() === "GET" && res.url() === copy.url());
  await open(bob, "/#live/" + id);
  assert.equal((await fetched).status(), 200);
  await saved(bob);
  await shows(bob, ["canary kept", "canary from alice"]);
  await shows(alice, ["canary kept", "canary from alice"]);
  await keeps(bob, id, 0);
  // The new tab writes as itself after that. Each key is an edit of a single operation.
  await fields(bob).first().press("End");
  await fields(bob).first().pressSequentially(" ok");
  await shows(alice, ["canary kept ok", "canary from alice"]);
  await saved(bob);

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
  const gone = await meant(bob, "room", his.actor!);
  assert.deepEqual([gone.status, gone.actor], [403, his.actor]);
  assert.deepEqual(wrong, []);
});
