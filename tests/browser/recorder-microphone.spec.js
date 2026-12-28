// The recorder with a browser's own microphone and the real audio script. Only Chromium has a made-up microphone that
// needs no computer with one.
import { expect, test } from "./recorder.js";

test.skip(({ browserName }) => browserName !== "chromium", "only Chromium has a made-up microphone");
test.use({
  time: "real",
  microphone: "real",
  launchOptions: { args: ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"] },
});

test("the microphone becomes pieces of 16 kHz sound", async ({ recorder, page }) => {
  await recorder.start();
  const sent = await page.waitForRequest("**/recorder/pieces/0**", { timeout: 20_000 });
  const sound = sent.postDataBuffer();
  expect(sound.length).toBe(5 * 16_000 * 2);
  const samples = new Int16Array(new Uint8Array(sound).buffer);
  expect(Math.max(...samples), "it isn't silent").toBeGreaterThan(1000);
  // The clock of the sound and the page's agree.
  expect(Number(new URL(sent.url()).searchParams.get("at"))).toBeLessThan(1000);
});
