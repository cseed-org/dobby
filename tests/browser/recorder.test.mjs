// What the recorder's page does about sound that could get lost.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { Recorder, launch } from "./stand-in.mjs";

const MINUTE = 60;
let browser;
before(async () => (browser = await launch()));
after(() => browser.close());

const near = (found, expected, by = 1500) =>
  assert.ok(Math.abs(found - expected) <= by, `${found} is not about ${expected}`);

test("half an hour without a connection costs nothing", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(29 * MINUTE);
  assert.match(await recorder.says("connection"), /The last 2\d minutes wait on this device/);
  recorder.isOffline = false;
  await recorder.until(async () => !(await recorder.isShown("connection")), "all sound is sent");
  await recorder.press("stop");
  await recorder.until(() => recorder.stops.length > 0, "the end");
  assert.deepEqual(recorder.gaps(), []);
  assert.ok(recorder.end > 29 * MINUTE * 1000);
  const [stop] = recorder.stops;
  assert.equal(Number(stop.pieces), recorder.pieces.length);
  near(Number(stop.at), recorder.end);
  assert.deepEqual(recorder.errors, []);
});

test("sound that doesn't fit any more is a gap, and the page says so", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  recorder.isOffline = true;
  await recorder.pass(32 * MINUTE);
  assert.match(await recorder.says("connection"), /New sound is lost until it is back/);
  recorder.isOffline = false;
  await recorder.until(async () => !(await recorder.isShown("connection")), "all sound is sent");
  await recorder.pass(10);
  const gaps = recorder.gaps();
  assert.equal(gaps.length, 1);
  assert.equal(gaps[0].gap, "lost");
  near(gaps[0].from, 30 * MINUTE * 1000, 6000);
});

test("ending without the rest says where the recording ended", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(MINUTE);
  const ended = recorder.elapsed;
  await recorder.press("stop");
  await recorder.pass(20);
  await recorder.press("give-up");
  recorder.isOffline = false;
  await recorder.until(() => recorder.stops.length > 0, "the end");
  const [stop] = recorder.stops;
  assert.equal(stop.pieces, undefined);
  near(Number(stop.at), ended);
  assert.ok(recorder.end < 15_000);
});

test("a microphone that a call took is missing until the end", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(20);
  await recorder.page.evaluate(() => (window.microphone.isOn = false));
  await recorder.pass(40);
  await recorder.press("stop");
  await recorder.until(() => recorder.stops.length > 0, "the end");
  near(recorder.end, 20_000);
  near(Number(recorder.stops[0].at), 60_000);
  assert.equal(recorder.stops[0].gap, "away");
});

test("a pause before the end is called a pause", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(10);
  await recorder.press("pause");
  await recorder.pass(30);
  await recorder.press("stop");
  await recorder.until(() => recorder.stops.length > 0, "the end");
  near(Number(recorder.stops[0].at), 40_000);
  assert.equal(recorder.stops[0].gap, "paused");
});

test("three hours end by themselves, with all their sound", async () => {
  const recorder = await Recorder.open(browser);
  recorder.before = 3 * 3_600_000 - 20_000;
  await recorder.record();
  await recorder.until(() => recorder.stops.length > 0, "the end");
  assert.equal(Number(recorder.stops[0].at), 3 * 3_600_000);
  assert.ok(recorder.pieces.every(({ at }) => at < 3 * 3_600_000));
  near(recorder.end, 3 * 3_600_000);
});

test("a start may take as long as Dobby allows", async () => {
  const recorder = await Recorder.open(browser);
  recorder.startTakes = 80_000;
  await recorder.start();
  await recorder.pass(70);
  assert.match(await recorder.says("start-problem"), /getting ready/);
  await recorder.until(() => recorder.isShown("during"), "it records");
  await recorder.pass(10);
  assert.ok(recorder.pieces.length > 0);
  assert.ok(recorder.pieces[0].at < 2000);
});

test("setting the computer's clock changes nothing", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(12);
  for (const time of ["2026-12-26T14:00:00Z", "2026-12-26T09:00:00Z"]) {
    await recorder.page.clock.setSystemTime(new Date(time));
    await recorder.pass(20);
  }
  assert.deepEqual(recorder.gaps(), []);
  near(recorder.end, recorder.elapsed, 6000);
  assert.ok(!(await recorder.isShown("connection")));
});

test("after a sleep that the page didn't notice, Dobby's clock counts", async () => {
  const recorder = await Recorder.open(browser);
  await recorder.record();
  await recorder.pass(12);
  recorder.sleep(10 * MINUTE);
  await recorder.pass(20);
  const gaps = recorder.gaps();
  assert.equal(gaps.length, 1);
  near(gaps[0].to - gaps[0].from, 10 * MINUTE * 1000, 6000);
  near(recorder.end, recorder.elapsed, 6000);
});

test("only a deleted meeting is called deleted", async () => {
  for (const [status, answer, says] of [
    [200, { ended: true, dropped: true }, /meeting was deleted/],
    [410, { says: "It goes on in another tab." }, /^It goes on in another tab.$/],
  ]) {
    const recorder = await Recorder.open(browser);
    await recorder.record();
    recorder.answer = [status, answer];
    await recorder.until(() => recorder.isShown("after"), "it ends");
    assert.match(await recorder.says("sending"), says);
  }
});

test("a real browser's microphone becomes pieces of 16 kHz sound", async () => {
  const real = await launch("--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream");
  try {
    const recorder = await Recorder.open(real, { hasMadeUpTime: false });
    const { page } = recorder;
    await page.check("#agreed");
    await page.click("#test");
    await page.click("#start", { timeout: 15_000 });
    if ((await recorder.says("start")) === "Start anyway") await page.click("#start");
    const sent = await page.waitForRequest("**/recorder/pieces/0**", { timeout: 15_000 });
    const sound = sent.postDataBuffer();
    assert.equal(sound.length, 5 * 16_000 * 2);
    const samples = new Int16Array(sound.buffer.slice(sound.byteOffset, sound.byteOffset + sound.length));
    assert.ok(Math.max(...samples) > 1000, "it isn't silent");
    // The page noticed no time of its own that differs from the sound's.
    assert.ok(Number(new URL(sent.url()).searchParams.get("at")) < 1000);
    assert.deepEqual(recorder.errors, []);
  } finally {
    await real.close();
  }
});
