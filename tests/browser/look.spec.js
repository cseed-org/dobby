// Every page, in light and dark, on a phone and a desktop, alone and in the dashboard's frame.
import { DOBBY, expect, expectGoodPage, open, test } from "./club.js";

const PAGES = [["/", "Status"], ["/settings", "Settings"], ["/audit", "Audit log"], ["/recorder", "Recorder"]];

for (const colorScheme of ["light", "dark"]) {
  for (const [size, viewport] of [["phone", { width: 360, height: 740 }], ["desktop", { width: 1280, height: 800 }]]) {
    for (const framed of [false, true]) {
      test.describe(`${colorScheme}, ${size}${framed ? ", framed" : ""}`, () => {
        test.use({ colorScheme, viewport });

        test("every page", async ({ page }, info) => {
          for (const [path, title] of PAGES) {
            // It never opens in a frame: errors.spec.js.
            if (framed && path === "/recorder") continue;
            const where = await open(page, path, { framed });
            await expect(where.getByRole("heading", { level: 1, name: title })).toBeVisible();
            await expectGoodPage(page, where);
            const dark = await where.evaluate(() => getComputedStyle(document.body).backgroundColor);
            expect(dark).toBe(colorScheme === "dark" ? "rgb(24, 26, 24)" : "rgb(255, 255, 255)");
            const picture = info.outputPath(`${title}.png`);
            await page.screenshot({ path: picture, fullPage: !framed });
          }
        });
      });
    }
  }
}

test.describe("with the computer's own colors", () => {
  // Otherwise Playwright decides for each frame.
  test.use({ colorScheme: null });

  test("the frame follows the dashboard's", async ({ page, browserName }) => {
    test.fail(browserName === "webkit", "In Safari, a frame has the computer's colors, whatever the page around it says");
    const where = await open(page, "/", { framed: true });
    for (const [scheme, color] of [["dark", "rgb(24, 26, 24)"], ["light", "rgb(255, 255, 255)"]]) {
      await page.evaluate((scheme) => document.documentElement.style.setProperty("color-scheme", scheme), scheme);
      await expect.poll(() => where.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe(color);
    }
  });
});

test("the text can be twice as big", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 400 });
  for (const [path] of PAGES) {
    await open(page, path);
    await page.evaluate(() => document.documentElement.style.setProperty("font-size", "200%"));
    await expectGoodPage(page);
  }
});

test.describe("right after the installation", () => {
  test.use({ kind: "new" });

  test("it says what is missing", async ({ page }) => {
    await open(page, "/");
    await expect(page.getByText("Nobody can use Dobby yet.")).toBeVisible();
    await expectGoodPage(page);
    await page.getByRole("link", { name: "Choose which roles may" }).click();
    await expect(page).toHaveURL(`${DOBBY}/settings#roles`);
    await expect(page.locator("#roles")).toBeInViewport();
    await expect(page.getByText("Dobby doesn't answer their questions.")).toBeVisible();
    await expectGoodPage(page);
  });
});
