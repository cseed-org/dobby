// The recorder's page without Dobby: its answers, its time and its microphone are made up. So half an hour without a
// connection takes seconds.
import { test as base, expect } from "@playwright/test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { DOBBY } from "./club.js";

const START = Date.parse("2026-12-26T12:00:00Z");
export const THREE_HOURS = 3 * 3_600_000;
/** How long Dobby waits for a browser that doesn't answer. */
const LONGEST_AWAY = (() => {
  const source = readFileSync(join(import.meta.dirname, "../../crates/dobby-app/src/meetings/recording.rs"), "utf8");
  return Number(source.match(/LONGEST_AWAY: SignedDuration = SignedDuration::from_mins\((\d+)\)/)[1]) * 60_000;
})();
const web = (name) => readFileSync(join(import.meta.dirname, "../../crates/dobby/src/web", name), "utf8");
const FILES = {
  "/recorder": ["text/html; charset=utf-8", readFileSync(join(import.meta.dirname, "recorder.html"), "utf8")],
  "/recorder.js": ["text/javascript", web("recorder.js")],
  "/recorder-microphone.js": ["text/javascript", web("recorder-microphone.js")],
  "/style.css": ["text/css", web("style.css")],
};

/** Runs in the page: a microphone that gives a batch every tenth of a second, while `microphone.isOn`. */
function madeUpMicrophone() {
  window.microphone = { isOn: true, level: 0.1 };
  const track = Object.assign(new EventTarget(), {
    muted: false,
    readyState: "live",
    getSettings: () => ({ deviceId: "one" }),
    stop() {},
  });
  // WebKit on Linux has none.
  Object.defineProperty(navigator, "mediaDevices", {
    value: {
      getUserMedia: async () => ({ getTracks: () => [track], getAudioTracks: () => [track] }),
      enumerateDevices: async () => [{ kind: "audioinput", label: "One", deviceId: "one" }],
    },
  });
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
      setInterval(() => {
        const { isOn, level } = window.microphone;
        if (!isOn || node !== this) return;
        const samples = new Int16Array(1600).fill(level * 32767);
        this.port.onmessage?.({ data: { samples, level, peak: level, until: performance.now() / 1000 } });
      }, 100);
    }
    connect() {}
  };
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
  /** Mistakes in the scripts. */
  errors = [];
  isOffline = false;
  /** The answer to every request about the recording, if not the usual one: status and content. */
  answer = null;
  /** Dobby takes this many pieces, but its answers break off. Playwright can't break one off, but half an answer
   * takes the same way through the script. */
  cutOff = 0;
  /** The speech to text fails. */
  isDeaf = false;
  /** Much sound waits at Dobby, and becomes text. */
  isBehind = false;
  /** How long Dobby needs to notice that it is deaf, in milliseconds. */
  deafTakes = 0;
  /** Dobby takes nothing more. */
  hasEnded = false;
  /** How many times the page sent a piece, also if Dobby didn't take it. */
  sent = 0;
  /** In milliseconds. */
  startTakes = 0;
  /** How much of the recording was over when the page began, for one that goes on. */
  before = 0;
  #madeUp = 0;
  #began = 0;
  /** When the page was there last. */
  #seen = 0;

  /** Each is `made up` or `real`. */
  constructor(page, { time = "made up", microphone = "made up" }) {
    this.page = page;
    this.hasMadeUp = { time: time === "made up", microphone: microphone === "made up" };
  }

  async open() {
    const { page } = this;
    page.on("pageerror", (error) => this.errors.push(error.message));
    if (this.hasMadeUp.time) await page.clock.install({ time: START });
    if (this.hasMadeUp.microphone) await page.context().addInitScript(madeUpMicrophone);
    await page.route("**/*", (route) => this.#handle(route));
    await page.goto(`${DOBBY}/recorder?meeting=m1`);
    if (this.hasMadeUp.time) await page.clock.pauseAt(START + 60_000);
  }

  /** Dobby's time. The page's is never ahead of it. */
  get #time() {
    return this.hasMadeUp.time ? this.#madeUp : Date.now();
  }

  /** How long Dobby records, in milliseconds. */
  get elapsed() {
    return this.before + this.#time - this.#began;
  }

  async #wait(ms) {
    const ready = this.#time + ms;
    while (this.#time < ready) await new Promise((done) => setTimeout(done, 5));
  }

  async #handle(route) {
    const url = new URL(route.request().url());
    const known = FILES[url.pathname];
    if (known) return route.fulfill({ contentType: known[0], body: known[1] });
    if (this.isOffline) return route.abort("internetdisconnected");
    const says = (status, value) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(value) });
    if (url.pathname === "/recorder/start") {
      await this.#wait(this.startTakes);
      this.#began = this.#seen = this.#time;
      const elapsedMs = this.elapsed;
      return says(200, { isNew: true, key: "key", next: 0, elapsedMs, longestMs: THREE_HOURS, awayMs: LONGEST_AWAY }).catch(() => {});
    }
    const isPiece = url.pathname.startsWith("/recorder/pieces/");
    if (isPiece) this.sent++;
    if (this.answer) return says(...this.answer);
    if (url.pathname === "/recorder/progress") return says(200, { state: "heard", heardMs: 0, gaps: [] });
    const isTooLate = this.#time - this.#seen >= LONGEST_AWAY || this.elapsed >= THREE_HOURS + LONGEST_AWAY;
    if (this.hasEnded || isTooLate) {
      this.hasEnded = true;
      return says(200, { ended: true });
    }
    const query = Object.fromEntries(url.searchParams);
    if (isPiece) {
      const number = Number(url.pathname.split("/").at(-1));
      const at = Number(query.at);
      if (at > this.elapsed + 30_000) return says(400, { says: "no", elapsedMs: this.elapsed });
      if (this.isDeaf) {
        await this.#wait(this.deafTakes);
        // The page may be gone by then.
        return says(200, { next: this.pieces.length, notHeard: true, elapsedMs: this.elapsed }).catch(() => {});
      }
      if (number === this.pieces.length) {
        this.#seen = this.#time;
        this.pieces.push({ at, gap: query.gap, ms: (route.request().postDataBuffer()?.length ?? 0) / 32 });
      }
      if (this.cutOff > 0) {
        this.cutOff--;
        return route.fulfill({ status: 200, contentType: "application/json", body: '{"ne' });
      }
    }
    if (url.pathname === "/recorder/still-there") this.#seen = this.#time;
    if (url.pathname === "/recorder/stop" && !(Number(query.pieces) > this.pieces.length)) {
      this.stops.push(query);
      this.hasEnded = true;
      return says(200, { ended: true });
    }
    const catchingUp = this.isBehind || undefined;
    return says(200, { next: this.pieces.length, elapsedMs: this.elapsed, catchingUp });
  }

  /** Lets this much time pass in the page and for Dobby. Long steps are only for a page without a connection: with one,
   * the two clocks would differ by a step. */
  async pass(seconds, step = 1) {
    for (let passed = 0; passed < seconds; passed += step) {
      this.#madeUp += step * 1000;
      await this.page.clock.runFor(step * 1000);
    }
  }

  /** Only Dobby notices: the computer slept, and the page's clock stood still. */
  sleep(seconds) {
    this.#madeUp += seconds * 1000;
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
    // Three seconds of the room, and five of a sentence.
    await this.until(() => this.page.isEnabled("#start"), "the microphone is tested");
    await this.press("start");
    if ((await this.says("start")) === "Start anyway") await this.press("start");
  }

  async record() {
    await this.start();
    await this.page.locator("#during").waitFor();
  }

  /** Lets time pass until this is so. The answers take real time. */
  async until(isSo, what) {
    const started = Date.now();
    while (!(await isSo())) {
      if (Date.now() - started > 40_000) throw new Error(`it never happened: ${what}`);
      if (this.hasMadeUp.time) await this.pass(1);
      await new Promise((done) => setTimeout(done, 20));
    }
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

export const test = base.extend({
  /** `made up` or `real`. */
  time: ["made up", { option: true }],
  recorder: async ({ page, time }, use) => {
    const recorder = new Recorder(page, { time });
    await recorder.open();
    await use(recorder);
    expect(recorder.errors, "mistakes in the scripts").toEqual([]);
  },
});

export { expect };
