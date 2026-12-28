// What a test gets: a club with the real Dobby, a simulated officer dashboard, and a browser that finds both under
// their own HTTPS addresses. It reaches them through a proxy here, which refuses every other address.
import { test as base, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { spawn } from "node:child_process";
import { generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import { join } from "node:path";
import { createInterface } from "node:readline";

export const DOBBY = "https://dobby.club.test";
export const DASHBOARD = "https://officers.club.test";
/** What docs/architecture.md says that the dashboard's frame needs. */
const SANDBOX = "allow-forms allow-same-origin allow-scripts allow-popups allow-popups-to-escape-sandbox";
/** Where the club's clock starts, as in the Rust tests. */
export const START = "2026-12-26T20:00:00Z";

class Club {
  /** Who is signed in to the dashboard: `admin`, `officer`, or the error that the dashboard answers with. */
  visitor = "admin";
  now = START;
  /** Addresses that a page asked for and shouldn't have. */
  strangers = [];
  #answers = [];
  #sockets = new Set();

  static async start(kind) {
    const club = new Club();
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    club.key = privateKey;
    club.program = spawn(process.env.CLUB_PROGRAM, ["club", "--exact", "--ignored", "--nocapture"], {
      env: {
        CLUB_KIND: kind,
        CLUB_SITE: DOBBY,
        CLUB_DASHBOARD: DASHBOARD,
        CLUB_KEY: publicKey.export({ format: "jwk" }).x,
      },
      stdio: ["pipe", "pipe", "pipe"],
    });
    club.said = "";
    club.program.stderr.on("data", (text) => (club.said += text));
    createInterface({ input: club.program.stdout }).on("line", (line) => {
      club.said += `${line}\n`;
      if (line.startsWith("{")) club.#answers.shift()?.(JSON.parse(line));
    });
    Object.assign(club, await club.#answer());

    const folder = process.env.CLUB_CERTIFICATE;
    const certificate = { key: readFileSync(join(folder, "key")), cert: readFileSync(join(folder, "certificate")) };
    const site = https.createServer(certificate, (request, response) => club.#serve(request, response));
    await once(site.listen(0, "127.0.0.1"), "listening");
    const proxy = http.createServer((request, response) => {
      club.strangers.push(request.url);
      response.writeHead(403).end();
    });
    proxy.on("connect", (request, socket) => {
      socket.on("error", () => {});
      if (![DOBBY, DASHBOARD].some((known) => request.url === `${new URL(known).host}:443`)) {
        club.strangers.push(request.url);
        return socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
      }
      const through = net.connect(site.address().port, "127.0.0.1", () => {
        socket.write("HTTP/1.1 200 OK\r\n\r\n");
        through.pipe(socket).pipe(through);
      });
      through.on("error", () => socket.destroy());
      for (const one of [socket, through]) {
        club.#sockets.add(one);
        one.on("close", () => club.#sockets.delete(one));
      }
    });
    await once(proxy.listen(0, "127.0.0.1"), "listening");
    club.proxy = `http://127.0.0.1:${proxy.address().port}`;
    club.servers = [site, proxy];
    return club;
  }

  #answer() {
    return new Promise((resolve, reject) => {
      this.#answers.push(resolve);
      this.program.once("exit", () => reject(new Error(`The club ended:\n${this.said}`)));
    });
  }

  async #ask(what) {
    const answer = this.#answer();
    this.program.stdin.write(`${what}\n`);
    await answer;
  }

  /** Dobby's clock, and the dashboard's. The browser's stays. */
  async setTime(time) {
    await this.#ask(`time ${time}`);
    this.now = time;
  }

  /** Discord doesn't answer any more. */
  discordGoes() {
    return this.#ask("discord-goes");
  }

  async end() {
    const ended = once(this.program, "exit");
    this.program.stdin.end();
    for (const server of this.servers) server.close();
    for (const socket of this.#sockets) socket.destroy();
    await ended;
  }

  #serve(request, response) {
    if (request.headers.host === new URL(DASHBOARD).host) return this.#dashboard(request, response);
    const { hostname: address, port } = new URL(`http://${this.address}`);
    const asked = http.request(
      { host: address, port, method: request.method, path: request.url, headers: request.headers, agent: false },
      (answer) => {
        response.writeHead(answer.statusCode, answer.rawHeaders);
        answer.pipe(response);
      },
    );
    asked.on("error", () => response.destroy());
    request.pipe(asked);
  }

  /** As docs/architecture.md says that the dashboard behaves. */
  #dashboard(request, response) {
    const url = new URL(request.url, DASHBOARD);
    const page = { "content-type": "text/html; charset=utf-8" };
    if (url.pathname === "/api/dobby/sign-in") {
      const isSignedIn = request.headers.cookie?.includes("dashboard=signed-in");
      const state = url.searchParams.get("state");
      const what = isSignedIn ? this.#code(state) : "error=signed_out";
      return response
        .writeHead(302, {
          location: `${DOBBY}/sign-in?state=${state}&${what}`,
          "x-frame-options": "DENY",
          "content-security-policy": "frame-ancestors 'none'",
        })
        .end();
    }
    if (url.pathname === "/sign-in") {
      const cookie = "dashboard=signed-in; Path=/; Secure; HttpOnly; SameSite=Lax";
      return response.writeHead(200, { ...page, "set-cookie": cookie }).end(html("Signed in", ""));
    }
    if (url.pathname === "/dobby") {
      const frame = `<iframe title="Dobby" sandbox="${SANDBOX}" src="${DOBBY}${url.searchParams.get("page") ?? "/"}"></iframe>`;
      return response
        .writeHead(200, { ...page, "content-security-policy": `frame-src ${DOBBY} ${DASHBOARD}` })
        .end(html("Officer dashboard", frame));
    }
    response.writeHead(404).end();
  }

  #code(state) {
    if (this.visitor !== "admin" && this.visitor !== "officer") return `error=${this.visitor}`;
    const now = Math.floor(Date.parse(this.now) / 1000);
    const payload = Buffer.from(
      JSON.stringify({
        aud: DOBBY, iat: now, exp: now + 60, jti: randomUUID(), state,
        discordId: this.admin, admin: this.visitor === "admin",
      }),
    ).toString("base64url");
    const signature = sign(null, Buffer.from(`dobby-sign-in-v1.${payload}`), this.key);
    return `code=${payload}.${signature.toString("base64url")}`;
  }
}

const html = (title, content) => `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>${title}</title><style>
:root { color-scheme: light dark; }
body { background: Canvas; color: CanvasText; margin: 0; } h1 { font: 1rem sans-serif; margin: 0; padding: 1rem; }
iframe { border: 0; display: block; height: calc(100vh - 4rem); width: 100%; }
</style></head><body><main><h1>${title}</h1>${content}</main></body></html>`;

export const test = base.extend({
  /** `new` is a club right after the installation. */
  kind: ["full", { option: true }],
  club: async ({ kind }, use, info) => {
    const club = await Club.start(kind);
    await use(club);
    if (info.status !== info.expectedStatus) await info.attach("club", { body: club.said });
    await club.end();
    expect(club.strangers.filter((one) => !OF_THE_BROWSER.test(one)), "other addresses").toEqual([]);
  },
  proxy: async ({ club }, use) => use({ server: club.proxy }),
  /** What the browser complained about. A test that expects something takes it out. */
  complaints: async ({ context }, use) => {
    const complaints = [];
    context.on("console", (message) => {
      const text = message.text();
      const counts = !NOT_THE_PAGES.some((known) => known.test(text));
      if (["error", "warning"].includes(message.type()) && counts) complaints.push(text);
    });
    context.on("weberror", (error) => complaints.push(String(error.error())));
    await use(complaints);
    expect(complaints, "complaints of the browser").toEqual([]);
  },
  /** Someone who is signed in to the dashboard. */
  page: async ({ page, complaints: _ }, use) => {
    await page.goto(`${DASHBOARD}/sign-in`);
    await use(page);
  },
});

/** Takes out what browsers say about an answer with this status, and nothing else. */
export function expectOnlyStatus(complaints, status) {
  const others = complaints.splice(0).filter((one) => !one.includes(`status of ${status}`));
  expect(others, "other complaints of the browser").toEqual([]);
}

/** What browsers ask for by themselves. */
const OF_THE_BROWSER = /mozilla|firefox|google|gstatic/;

/** What browsers complain about and no page can help: Firefox looks for an icon by itself, and its other line is about
 * axe. WebKit's is about Playwright, which hides the cursor for a picture. */
const NOT_THE_PAGES = [
  /^\[JavaScript Error: "Content-Security-Policy: .*favicon\.ico/,
  /Layout was forced before the page was fully loaded/,
  /^Refused to apply a stylesheet because its hash, its nonce, or 'unsafe-inline' does not appear/,
];

/** Playwright's WebKit for Linux sends no cookies in a frame. Safari, and WebKit on a Mac, do. */
export function skipWithoutFrames(page) {
  const isWebKit = page.context().browser().browserType().name() === "webkit";
  test.skip(isWebKit && process.platform === "linux", "WebKit on Linux sends no cookies in a frame");
}

/** Opens one of Dobby's pages alone or in the dashboard's frame, and returns where it is. */
export async function open(page, path, { framed = false } = {}) {
  if (!framed) {
    await page.goto(DOBBY + path);
    return page;
  }
  skipWithoutFrames(page);
  await page.goto(`${DASHBOARD}/dobby?page=${encodeURIComponent(path)}`);
  const frame = await (await page.locator("iframe").elementHandle()).contentFrame();
  await frame.waitForURL((url) => url.origin === DOBBY && url.pathname !== "/sign-in");
  return frame;
}

/** The rules of axe for WCAG 2.2 AA and its own advice, and nothing that sticks out at the side. */
export async function expectGoodPage(page, where = page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    // The dashboard and Dobby each have a main part, and each page is right to.
    .disableRules(where === page ? [] : ["landmark-unique"])
    .analyze();
  const found = violations.map(({ id, nodes }) => ({ id, where: nodes.map((node) => `${node.target} ${node.failureSummary}`) }));
  expect(found, "found by axe").toEqual([]);
  const wide = await where.evaluate(() => {
    const edge = document.documentElement.clientWidth;
    const scrolls = (one) => one && (getComputedStyle(one).overflowX !== "visible" || scrolls(one.parentElement));
    return [...document.body.querySelectorAll("*")]
      .filter((one) => one.getBoundingClientRect().right > edge + 1 && !scrolls(one.parentElement))
      .map((one) => one.outerHTML.slice(0, 120));
  });
  expect(wide, "wider than the page").toEqual([]);
}

export { expect };
