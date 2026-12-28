// What people see when something is wrong.
import { DOBBY, expect, expectGoodPage, expectOnlyStatus, open, skipWithoutFrames, test } from "./club.js";

for (const framed of [false, true]) {
  test.describe(framed ? "in the frame" : "alone", () => {
    for (const [visitor, text] of [
      ["signed_out", "Sign in to the officer dashboard first."],
      ["no_discord", "Your dashboard account has no Discord account."],
      ["not_officer", "Dobby's page is for officers."],
      ["something_new", "The dashboard didn't sign you in."],
    ]) {
      test(`the dashboard says ${visitor}`, async ({ page, club, complaints }) => {
        if (framed) skipWithoutFrames(page);
        club.visitor = visitor;
        const to = framed ? `https://officers.club.test/dobby?page=/settings` : `${DOBBY}/settings`;
        await page.goto(to);
        const where = framed ? page.frameLocator("iframe") : page;
        await expect(where.getByText(text)).toBeVisible();
        const frame = framed ? page.frames()[1] : page;
        await expectGoodPage(page, frame);
        // The way back leads to the page that they wanted.
        club.visitor = "admin";
        await where.getByRole("link", { name: "Sign in again" }).click();
        await expect(where.getByRole("heading", { level: 1, name: "Settings" })).toBeVisible();
        expectOnlyStatus(complaints, 403);
      });
    }
  });
}

test("an officer sees no settings", async ({ page, club, complaints }) => {
  club.visitor = "officer";
  await open(page, "/");
  await expect(page.getByRole("link", { name: "Status" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Settings" })).toHaveCount(0);
  await expectGoodPage(page);
  await open(page, "/settings");
  await expect(page.getByText("Only dashboard admins can see and change Dobby's settings.")).toBeVisible();
  await expectGoodPage(page);
  expectOnlyStatus(complaints, 403);
});

test("Discord doesn't answer", async ({ page, club, complaints }) => {
  await open(page, "/settings");
  await club.discordGoes();
  await page.locator("#relay").getByRole("combobox").selectOption(club.channels.general);
  await page.locator("#relay").getByRole("button", { name: "Save" }).click();
  await expect(page.locator("#relay").getByRole("status")).toContainText("Discord doesn't answer Dobby");
  await expectGoodPage(page);
  for (const path of ["/", "/settings", "/audit"]) {
    await open(page, path);
    if (path !== "/audit") await expect(page.getByText(/Discord doesn't answer/).first()).toBeVisible();
    await expectGoodPage(page);
  }
  expectOnlyStatus(complaints, 503);
});

test("a session that ended while someone typed", async ({ page, complaints }) => {
  await open(page, "/settings");
  await page.context().clearCookies({ name: "__Host-dobby-session" });
  await page.locator("#time-zone").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("You were signed out. Nothing was changed.")).toBeVisible();
  await expectGoodPage(page);
  await page.getByRole("link", { name: "Sign in again" }).click();
  await expect(page.locator("#time-zone")).toBeInViewport();
  expectOnlyStatus(complaints, 401);
});

test("an address that doesn't exist", async ({ page, complaints }) => {
  await open(page, "/");
  await page.goto(`${DOBBY}/setings`);
  await expect(page.getByRole("link", { name: "Back to Dobby's page" })).toBeVisible();
  await expectGoodPage(page);
  expectOnlyStatus(complaints, 404);
});

test("the recorder opens in a tab of its own and never in a frame", async ({ page, complaints }) => {
  const where = await open(page, "/", { framed: true });
  const opened = page.context().waitForEvent("page");
  await where.getByRole("link", { name: "Recorder" }).click();
  const recorder = await opened;
  await expect(recorder.getByRole("heading", { level: 1 })).toHaveText("Recorder");
  await expectGoodPage(recorder);

  // Each browser shows something else instead, but all say why.
  expect(complaints).toEqual([]);
  await page.goto("https://officers.club.test/dobby?page=/recorder", { waitUntil: "commit" });
  await expect.poll(() => complaints.some((one) => /frame-ancestors/.test(one))).toBe(true);
  expect(complaints.splice(0).filter((one) => !/frame-ancestors/.test(one))).toEqual([]);
});
