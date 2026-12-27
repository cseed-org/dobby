// The recorder's page in a real browser, without Dobby: its answers, its time and its microphone are made up.
// So half an hour without a connection takes seconds.
import { readFileSync } from "node:fs";
import { chromium } from "playwright-core";

const ORIGIN = "https://dobby.example.org";
const HOUR = 3_600_000;
const file = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const FILES = {
  // `the_browser_tests_have_the_page_as_it_is` in dobby/src/web/tests/recorder.rs keeps it up to date.
  "/recorder": ["text/html; charset=utf-8", file("recorder.html")],
  "/recorder.js": ["text/javascript", file("../../crates/dobby/src/web/recorder.js")],
  "/recorder-microphone.js": ["text/javascript", file("../../crates/dobby/src/web/recorder-microphone.js")],
  "/style.css": ["text/css", file("../../crates/dobby/src/web/style.css")],
};

export function launch(...args) {
  return chromium.launch({ channel: "chrome", args });
}

/** Runs in the page: a microphone that gives a batch every tenth of a second, while `microphone.isOn`. */
function madeUpMicrophone() {
  window.microphone = { isOn: true, level: 0.1 };
  const track = Object.assign(new EventTarget(), {
    muted: false,
    readyState: "live",
    getSettings: () => ({ deviceId: "one" }),
    stop() {},
  });
  navigator.mediaDevices.getUserMedia = async () => ({ getTracks: () => [track], getAudioTracks: () => [track] });
  navigator.mediaDevices.enumerateDevices = async () => [{ kind: "audioinput", label: "One", deviceId: "one" }];
  let node;
  window.AudioContext = class extends EventTarget {
    state = "running";
    destination = {};
    audioWorklet = { addModule: async () => {} };
    get currentTime() {
      return performance.now() / 1000;
    }
    async resume() {}
    async close() {
      node = undefined;
    }
    createMediaStreamSource() {
      return { connect() {}, disconnect() {} };
    }
  };
  window.AudioWorkletNode = class {
    port = {};
    constructor() {
      node = this;
    }
    connect() {}
  };
  setInterval(() => {
    const { isOn, level } = window.microphone;
    if (!isOn) return;
    const samples = new Int16Array(1600).fill(level * 32767);
    node?.port.onmessage?.({ data: { samples, level, peak: level, until: performance.now() / 1000 } });
  }, 100);
  // By the made-up time as well.
  AbortSignal.timeout = (ms) => {
    const control = new AbortController();
    setTimeout(() => control.abort(new DOMException("too slow", "TimeoutError")), ms);
    return control.signal;
  };
}

export class Recorder {
  /** Pieces that Dobby took: `{ at, gap, ms }`, in milliseconds. */
  pieces = [];
  /** What the page said at the end. */
  stops = [];
  isOffline = false;
  /** The answer to every request about the recording, if not the usual one. */
  answer = null;
  startTakes = 0;
  /** How much of the recording was over when the page began, for one that goes on. */
  before = 0;
  #time = 0;
  #began = 0;

  static async open(browser, { hasMadeUpTime = true } = {}) {
    const recorder = new Recorder();
    const context = await browser.newContext({ viewport: { width: 360, height: 760 } });
    const page = await context.newPage();
    recorder.page = page;
    page.setDefaultTimeout(10_000);
    page.on("pageerror", (error) => recorder.errors.push(error.message));
    page.on("dialog", (dialog) => dialog.accept());
    if (hasMadeUpTime) {
      await page.clock.install({ time: new Date("2026-12-26T12:00:00Z") });
      await page.addInitScript(madeUpMicrophone);
    }
    await page.route("**/*", (route) => recorder.#handle(route));
    await page.goto(`${ORIGIN}/recorder?meeting=m1`);
    if (hasMadeUpTime) await page.clock.pauseAt(new Date("2026-12-26T12:01:00Z"));
    return recorder;
  }
  errors = [];

  get elapsed() {
    return this.before + this.#time - this.#began;
  }

  async #handle(route) {
    const url = new URL(route.request().url());
    const known = FILES[url.pathname];
    if (known) return route.fulfill({ contentType: known[0], body: known[1] });
    if (this.isOffline) return route.abort("internetdisconnected");
    const says = (status, value) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(value) });
    if (url.pathname === "/recorder/start") {
      const ready = this.#time + this.startTakes;
      while (this.#time < ready) await new Promise((done) => setTimeout(done, 5));
      this.#began = this.#time;
      const elapsedMs = this.elapsed;
      return says(200, { isNew: true, key: "key", next: 0, elapsedMs, longestMs: 3 * HOUR }).catch(() => {});
    }
    if (this.answer) return says(...this.answer);
    const query = Object.fromEntries(url.searchParams);
    if (url.pathname.startsWith("/recorder/pieces/")) {
      const number = Number(url.pathname.split("/").at(-1));
      const at = Number(query.at);
      if (at > this.elapsed + 30_000) return says(400, { says: "no", elapsedMs: this.elapsed });
      if (number === this.pieces.length) {
        this.pieces.push({ at, gap: query.gap, ms: route.request().postDataBuffer().length / 32 });
      }
    }
    if (url.pathname === "/recorder/stop") this.stops.push(query);
    if (url.pathname === "/recorder/progress") return says(200, { state: "heard", heardMs: 0, gaps: [] });
    return says(200, { next: this.pieces.length, elapsedMs: this.elapsed });
  }

  /** Lets this much time pass in the page and for Dobby, a second at a time. */
  async pass(seconds) {
    for (let second = 0; second < seconds; second++) {
      this.#time += 1000;
      await this.page.clock.runFor(1000);
    }
  }

  /** Only Dobby notices: the computer slept, and the page's clock stood still. */
  sleep(seconds) {
    this.#time += seconds * 1000;
  }

  async press(id) {
    await this.page.click(`#${id}`);
  }

  says(id) {
    return this.page.innerText(`#${id}`);
  }

  isShown(id) {
    return this.page.isVisible(`#${id}`);
  }

  /** Tests the microphone, ticks the agreement and starts. */
  async start() {
    await this.page.check("#agreed");
    await this.press("test");
    await this.page.locator("#level-test").waitFor();
    await this.pass(9);
    await this.press("start");
    if ((await this.says("start")) === "Start anyway") await this.press("start");
  }

  async record() {
    await this.start();
    await this.page.locator("#during").waitFor();
  }

  /** Waits in real time, while the made-up time goes on, until this is so. */
  async until(isSo, what) {
    for (let tries = 0; tries < 200; tries++) {
      if (await isSo()) return;
      await this.pass(1);
    }
    throw new Error(`it never happened: ${what}`);
  }

  /** The gaps between the pieces, longer than what the browser rounds. */
  gaps() {
    let end = 0;
    const found = [];
    for (const { at, gap, ms } of this.pieces) {
      if (at - end > 1000) found.push({ from: end, to: at, gap });
      end = Math.max(end, at + ms);
    }
    return found;
  }

  get end() {
    const last = this.pieces.at(-1);
    return last ? last.at + last.ms : 0;
  }
}
