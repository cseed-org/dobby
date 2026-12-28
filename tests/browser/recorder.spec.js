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
  ["another tab is not", [410, { says: "It goes on in another tab." }], /^It goes on in another tab\.$/],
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
