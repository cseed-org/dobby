// What the recorder's page does about sound that could get lost, and how it looks while it records.
import { expectGoodPage } from "./club.js";
import { THREE_HOURS, expect, test } from "./recorder.js";

const MINUTE = 60;

/** In milliseconds. The page and the stand-in for Dobby can be a second apart, and a batch can be on its way. */
function expectNear(found, expected, by = 2500) {
  expect(Math.abs(found - expected), `${found} is about ${expected}`).toBeLessThanOrEqual(by);
}

async function stop(recorder) {
  await recorder.press("stop");
  await recorder.until(() => recorder.stops.length > 0, "the end");
  return recorder.stops[0];
}

test("half an hour without a connection costs nothing", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(29 * MINUTE, 5);
  expect(await recorder.says("connection")).toMatch(/The last 2\d minutes wait on this device/);
  recorder.isOffline = false;
  await recorder.until(async () => !(await recorder.isShown("connection")), "the connection is back");
  const { pieces, at } = await stop(recorder);
  expect(recorder.gaps()).toEqual([]);
  expect(recorder.end).toBeGreaterThan(29 * MINUTE * 1000);
  expect(Number(pieces)).toBe(recorder.pieces.length);
  expectNear(Number(at), recorder.end);
});

test("sound that doesn't fit any more is a gap, and the page says so", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  recorder.isOffline = true;
  await recorder.pass(32 * MINUTE, 5);
  expect(await recorder.says("connection")).toContain("New sound is lost until it is back");
  recorder.isOffline = false;
  await recorder.until(() => recorder.gaps().length > 0, "the sound after the gap arrives");
  const [{ from, gap }] = recorder.gaps();
  expect(gap).toBe("lost");
  expectNear(from, 30 * MINUTE * 1000, 6000);
});

test("sound from before a pause that didn't fit is lost, not paused", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  recorder.isOffline = true;
  await recorder.pass(31 * MINUTE, 5);
  await recorder.press("pause");
  await recorder.pass(30);
  recorder.isOffline = false;
  await recorder.until(async () => !(await recorder.isShown("connection")), "the connection is back");
  await recorder.press("pause");
  await recorder.until(() => recorder.gaps().length > 0, "the sound after the pause arrives");
  expect(recorder.gaps()[0].gap).toBe("lost");
});

test("the page says until when Dobby waits, and then what is lost", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(20 * MINUTE, 5);
  // It began about a minute after the hour, in whatever time zone.
  expect(await recorder.says("connection")).toMatch(/Dobby waits for them until \d{1,2}:3[6-8]/);
  await recorder.press("stop");
  await recorder.until(async () => /until \d{1,2}:3[6-8]/.test(await recorder.says("sending")), "it says so after the end too");
  await recorder.pass(16 * MINUTE, 5);
  const lost = /The (19|20) minutes of sound that waited here are lost/;
  await recorder.until(async () => lost.test(await recorder.says("sending")), "it says what is lost");
  expect(recorder.hasEnded, "only the page knows it so far").toBe(false);
  recorder.isOffline = false;
  await recorder.until(() => recorder.isShown("why"), "Dobby says that it ended");
  expect(await recorder.says("why")).toMatch(/The last (19|20) minutes of sound had not arrived and are lost/);
  expect(recorder.end).toBeLessThan(16_000);
});

test("a meeting that goes on without Dobby hears that it has to take notes", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  recorder.isOffline = true;
  await recorder.pass(36 * MINUTE, 5);
  const says = /ended this recording\. The 30 minutes of sound that waited here are lost\. Take notes by hand/;
  await recorder.until(async () => says.test(await recorder.says("connection")), "it says so");
});

test("an answer that breaks off costs nothing", async ({ recorder }) => {
  test.slow();
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(8 * MINUTE, 5);
  recorder.cutOff = 1;
  recorder.isOffline = false;
  await recorder.until(async () => !(await recorder.isShown("connection")), "the connection is back");
  expect(recorder.cutOff).toBe(0);
  const { pieces, at } = await stop(recorder);
  expect(recorder.gaps()).toEqual([]);
  expect(Number(pieces)).toBe(recorder.pieces.length);
  expect(recorder.end).toBeGreaterThan(8 * MINUTE * 1000);
  expectNear(Number(at), recorder.end);
});

test("when Dobby lacks pieces, the rest still arrives, after a gap", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(30);
  await recorder.until(() => recorder.pieces.length >= 5, "sound arrives");
  recorder.pieces.splice(1);
  const before = recorder.sent;
  await recorder.until(() => recorder.pieces.length >= 5, "sound arrives again");
  expect(recorder.sent - before).toBeLessThan(8);
  const { pieces } = await stop(recorder);
  expect(Number(pieces)).toBe(recorder.pieces.length);
  expect(recorder.gaps().map(({ gap }) => gap)).toEqual(["lost"]);
});

for (const [what, answer] of [
  ["without a number", [200, {}]],
  ["with a number that never changes", [200, { next: 0 }]],
  ["403, but not from Dobby", [403, {}]],
  ["410, but not from Dobby", [410, {}]],
  ["that a piece came too slowly", [408, { says: "That piece came too slowly." }]],
]) {
  test(`an answer ${what} ends nothing, and the page waits before it asks again`, async ({ recorder }) => {
    await recorder.record();
    await recorder.pass(12);
    const before = recorder.sent;
    recorder.answer = answer;
    await recorder.pass(MINUTE);
    expect(recorder.sent - before).toBeLessThan(15);
    expect(await recorder.isShown("during")).toBe(true);
    recorder.answer = null;
    await recorder.until(() => recorder.end > 70_000, "all sound arrives");
    expect(recorder.gaps()).toEqual([]);
  });
}

test("people hear that the sound doesn't become text", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(10);
  recorder.isDeaf = true;
  const saysSo = async () => (await recorder.says("connection")).includes("Take notes by hand");
  await recorder.until(saysSo, "the page says so");
  expect(await recorder.says("connection")).not.toContain("No connection");
  recorder.isDeaf = false;
  await recorder.until(async () => !(await saysSo()), "it works again");
});

test("while Dobby catches up the page says it calmly, also during a pause", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(12);
  expect(await recorder.isShown("catching-up")).toBe(false);
  recorder.isBehind = true;
  await recorder.until(() => recorder.isShown("catching-up"), "it says so");
  expect(await recorder.says("catching-up")).toBe("Dobby is catching up. Nothing is lost.");
  expect(await recorder.isShown("connection")).toBe(false);
  await recorder.press("pause");
  await recorder.pass(5);
  expect(await recorder.isShown("catching-up")).toBe(true);
  recorder.isBehind = false;
  await recorder.until(async () => !(await recorder.isShown("catching-up")), "it is done");

  // After a loss, only the first half is true.
  await recorder.press("pause");
  recorder.isDeaf = true;
  await recorder.until(async () => (await recorder.says("connection")).includes("Take notes by hand"), "sound is lost");
  recorder.isBehind = true;
  recorder.isDeaf = false;
  await recorder.until(() => recorder.isShown("catching-up"), "it catches up again");
  expect(await recorder.says("catching-up")).toBe("Dobby is catching up.");
});

test("a speech to text that hangs doesn't look like a dead connection", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(12);
  recorder.isDeaf = true;
  // As long as Dobby waits for it to start again.
  recorder.deafTakes = 80_000;
  const said = new Set();
  await recorder.until(async () => {
    const text = await recorder.says("connection");
    said.add(text);
    return /can't turn the sound into text/.test(text);
  }, "it says what is wrong");
  expect([...said].filter((text) => /No connection/.test(text))).toEqual([]);
});

test("a tab that was taken over says how much sound it drops", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(12);
  recorder.isOffline = true;
  await recorder.pass(10 * MINUTE, 5);
  recorder.answer = [410, { says: "It goes on in another tab." }];
  recorder.isOffline = false;
  await recorder.until(() => recorder.isShown("after"), "it ends");
  expect(await recorder.says("sending")).toMatch(/^It goes on in another tab\. The last (9|10) minutes of sound had not arrived and are lost\.$/);
});

test("ending without the rest says where the recording ended", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(10);
  recorder.isOffline = true;
  await recorder.pass(MINUTE);
  const ended = recorder.elapsed;
  await recorder.press("stop");
  await recorder.until(() => recorder.isShown("give-up"), "the page offers to end");
  await recorder.press("give-up");
  recorder.isOffline = false;
  await recorder.until(() => recorder.stops.length > 0, "the end");
  const [{ pieces, at }] = recorder.stops;
  expect(pieces).toBeUndefined();
  expectNear(Number(at), ended);
  expect(recorder.end).toBeLessThan(16_000);
});

test("a microphone that a call took is missing until the end", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(20);
  await recorder.page.evaluate(() => {
    window.microphone.isOn = false;
  });
  await recorder.pass(40);
  const { at, gap } = await stop(recorder);
  expectNear(recorder.end, 20_000);
  expectNear(Number(at), 60_000);
  expect(gap).toBe("away");
});

test("a pause before the end is called a pause", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(10);
  await recorder.press("pause");
  await recorder.pass(30);
  const { at, gap } = await stop(recorder);
  expectNear(Number(at), 40_000);
  expect(gap).toBe("paused");
});

test("three hours end by themselves, with all their sound", async ({ recorder }) => {
  recorder.before = THREE_HOURS - 20_000;
  await recorder.record();
  await recorder.until(() => recorder.stops.length > 0, "the end");
  expect(Number(recorder.stops[0].at)).toBe(THREE_HOURS);
  expect(recorder.pieces.filter(({ at }) => at >= THREE_HOURS)).toEqual([]);
  expectNear(recorder.end, THREE_HOURS);
});

test("a start may take as long as Dobby allows", async ({ recorder }) => {
  recorder.startTakes = 80_000;
  await recorder.start();
  await recorder.pass(70);
  expect(await recorder.says("start-problem")).toContain("getting ready");
  await recorder.until(() => recorder.isShown("during"), "it records");
  await recorder.until(() => recorder.pieces.length > 0, "sound arrives");
  expect(recorder.pieces[0].at).toBeLessThan(2000);
});

test("a start that takes too long can be pressed again", async ({ recorder }) => {
  recorder.startTakes = 100_000;
  await recorder.start();
  await recorder.until(async () => /Press the button again/.test(await recorder.says("start-problem")), "the page gives up");
  await recorder.pass(10);
  recorder.startTakes = 0;
  await recorder.press("start");
  await recorder.until(() => recorder.pieces.length > 0, "sound arrives");
});

test("setting the computer's clock changes nothing", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(12);
  for (const time of ["2026-12-26T14:00:00Z", "2026-12-26T09:00:00Z"]) {
    await recorder.page.clock.setSystemTime(new Date(time));
    await recorder.pass(20);
  }
  expect(await recorder.isShown("connection")).toBe(false);
  await stop(recorder);
  expect(recorder.gaps()).toEqual([]);
  expectNear(recorder.end, Number(recorder.stops[0].at));
  expect(recorder.end).toBeGreaterThan(50_000);
});

test("after a sleep that the page didn't notice, Dobby's clock counts", async ({ recorder }) => {
  await recorder.record();
  await recorder.pass(12);
  recorder.sleep(10 * MINUTE);
  await recorder.until(() => recorder.gaps().length > 0, "the sound after the sleep arrives");
  const [{ from, to, gap }] = recorder.gaps();
  expect(gap).toBe("away");
  expectNear(to - from, 10 * MINUTE * 1000);
});

for (const [what, answer, says] of [
  ["a deleted meeting is called deleted", [200, { ended: true, dropped: true }], /meeting was deleted/],
  ["another tab is not", [410, { says: "It goes on in another tab." }], /^It goes on in another tab\.( The last \d+ seconds of sound had not arrived and are lost\.)?$/],
]) {
  test(what, async ({ recorder }) => {
    await recorder.record();
    recorder.answer = answer;
    await recorder.until(() => recorder.isShown("after"), "it ends");
    expect(await recorder.says("sending")).toMatch(says);
  });
}

test.describe("in real time", () => {
  // The rules of axe wait for it.
  test.use({ time: "real", viewport: { width: 360, height: 740 } });

  test("it looks right before, during and after a recording", async ({ recorder, page }) => {
    const look = async () => {
      for (const colorScheme of ["light", "dark"]) {
        await page.emulateMedia({ colorScheme });
        await expectGoodPage(page);
      }
    };
    await look();
    await recorder.record();
    await look();
    await stop(recorder);
    await expect(page.locator("#to-draft")).toBeVisible();
    await look();
  });
});
