// Every form, saved and refused.
import { DOBBY, expect, expectGoodPage, expectOnlyStatus, open, test } from "./club.js";

const box = (where, name) => where.locator(`#${name}`);

async function save(where, name) {
  await box(where, name).getByRole("button", { name: "Save" }).click();
}

async function expectSaved(where, name) {
  await expect(box(where, name).getByRole("status")).toHaveText("Saved.");
  // The browser shows the setting again, and not the top of the page.
  await expect(box(where, name)).toBeInViewport();
}

for (const framed of [false, true]) {
  test(`every setting can be saved${framed ? " in the frame" : ""}`, async ({ page, club }) => {
    test.slow();
    const where = await open(page, "/settings", { framed });

    await box(where, "roles").getByLabel("Members").selectOption("Officer");
    await save(where, "roles");
    await expectSaved(where, "roles");
    await expect(box(where, "roles").getByLabel("Members")).toHaveValue("Officer");

    for (const [name, channel] of [["approvals", "officers"], ["late-events", "officers"], ["relay", "general"]]) {
      await box(where, name).getByRole("combobox").selectOption(club.channels[channel]);
      await save(where, name);
      await expectSaved(where, name);
      await expect(box(where, name).getByRole("combobox")).toHaveValue(club.channels[channel]);
    }

    await box(where, "digest").getByLabel("Post it in").selectOption(club.channels.projects);
    await box(where, "digest").getByLabel("Day").selectOption("Thursday");
    await box(where, "digest").getByLabel(/^Time/).fill("17:45");
    await save(where, "digest");
    await expectSaved(where, "digest");
    await expect(box(where, "digest").getByLabel(/^Time/)).toHaveValue("17:45");
    await expect(box(where, "digest").getByLabel("Day")).toHaveValue("Thursday");

    await box(where, "welcome").getByLabel(/^What to do first/).fill("\n  Say hello\nBring cookies 🍪\n");
    await box(where, "welcome").getByLabel(/^Links/).fill("Handbook https://example.org/handbook");
    await save(where, "welcome");
    await expectSaved(where, "welcome");
    await expect(box(where, "welcome").getByLabel(/^What to do first/)).toHaveValue("Say hello\nBring cookies 🍪");
    await expect(box(where, "welcome").getByRole("link", { name: "Handbook" })).toHaveAttribute("href", "https://example.org/handbook");

    await box(where, "notion").getByRole("textbox").fill("");
    await save(where, "notion");
    await expectSaved(where, "notion");

    await box(where, "time-zone").getByRole("textbox").fill("America/New_York");
    await save(where, "time-zone");
    await expectSaved(where, "time-zone");
    await expect(box(where, "digest").getByLabel("Time, in America/New_York")).toBeVisible();

    // A reload doesn't send the form again.
    if (!framed) {
      await page.reload();
      await expect(box(where, "time-zone").getByRole("textbox")).toHaveValue("America/New_York");
    }
    await expectGoodPage(page, where);
  });
}

test("memory is turned on, and off only after a question", async ({ page }) => {
  await open(page, "/settings");
  const memory = box(page, "memory");
  await memory.getByLabel("general").check();
  await memory.getByLabel("team-30").check();
  await save(page, "memory");
  await expectSaved(page, "memory");
  await expect(memory.getByLabel("team-30")).toBeChecked();

  await memory.getByLabel("general").uncheck();
  await save(page, "memory");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Turn memory off?");
  await expectGoodPage(page);
  await page.getByRole("link", { name: "Keep them" }).click();
  await expect(memory.getByLabel("general")).toBeChecked();

  await memory.getByLabel("general").uncheck();
  await save(page, "memory");
  await page.getByRole("button", { name: "Turn off and delete" }).click();
  await expectSaved(page, "memory");
  await expect(memory.getByLabel("general")).not.toBeChecked();
  await expect(memory.getByLabel("team-30")).toBeChecked();
});

test("what was refused stays in its field, with the reason", async ({ page, club, complaints }) => {
  await open(page, "/settings");
  const refused = async (name, reason) => {
    await save(page, name);
    await expect(box(page, name).getByRole("status")).toContainText(reason);
    await expect(box(page, name)).toBeInViewport();
    await expect(page.getByText("Not saved:")).toBeAttached();
    await expectGoodPage(page);
  };
  const zone = box(page, "time-zone").getByRole("textbox");
  await zone.fill("Mars/Olympus <b>");
  await refused("time-zone", "That isn't a time zone");
  await expect(zone).toHaveValue("Mars/Olympus <b>");

  const links = box(page, "welcome").getByLabel(/^Links/);
  await links.fill("Handbook http://example.org");
  await refused("welcome", /https/);
  await expect(links).toHaveValue("Handbook http://example.org");

  await box(page, "late-events").getByRole("combobox").selectOption(club.channels.general);
  await refused("late-events", "People who aren't officers can read that channel");

  const notion = box(page, "notion").getByRole("textbox");
  await notion.fill("not a link");
  await refused("notion", /./);
  await expect(notion).toHaveValue("not a link");
  // The browser notes the status of each refusal.
  expect(complaints.splice(0).filter((one) => !/40\d/.test(one))).toEqual([]);
});

test("an empty field is refused by the browser", async ({ page }) => {
  await open(page, "/settings");
  await box(page, "time-zone").getByRole("textbox").fill("");
  await save(page, "time-zone");
  await expect(page).toHaveURL(`${DOBBY}/settings`);
  await expect(box(page, "time-zone").getByRole("textbox")).toBeFocused();
});

test("two tabs don't overwrite each other", async ({ page, complaints }) => {
  const other = await page.context().newPage();
  await open(page, "/settings");
  await open(other, "/settings");
  await box(page, "welcome").getByLabel(/^What to do first/).fill("Mine");
  await save(page, "welcome");
  await expectSaved(page, "welcome");
  await box(other, "welcome").getByLabel(/^What to do first/).fill("Theirs");
  await save(other, "welcome");
  await expect(box(other, "welcome").getByRole("status")).toContainText("Someone changed this in the meantime");
  await expect(box(other, "welcome").getByLabel(/^What to do first/)).toHaveValue("Theirs");
  await expectGoodPage(other);
  expectOnlyStatus(complaints, 409);
});

for (const framed of [false, true]) {
  test(`an admin of ten minutes ago is asked again without a click${framed ? " in the frame" : ""}`, async ({ page, club }) => {
    const where = await open(page, "/settings", { framed });
    await box(where, "time-zone").getByRole("textbox").fill("Europe/Lisbon");
    await club.setTime("2026-12-26T20:11:00Z");
    await save(where, "time-zone");
    // The form was kept, and saved after the way over the dashboard.
    await expectSaved(where, "time-zone");
    await expect(box(where, "time-zone").getByRole("textbox")).toHaveValue("Europe/Lisbon");
    await club.setTime("2026-12-26T21:30:00Z");
    await where.getByRole("link", { name: "Audit log" }).click();
    await expect(where.getByRole("heading", { level: 1, name: "Audit log" })).toBeVisible();
    await expect(where.getByText("Europe/Lisbon")).toBeVisible();
  });
}

test("the audit log can be filtered and leafed through", async ({ page }) => {
  await open(page, "/audit");
  await page.getByRole("link", { name: "Older" }).click();
  await expect(page.getByRole("link", { name: "Newest" })).toBeVisible();
  await expectGoodPage(page);
  await page.getByLabel("Kind").selectOption("Tasks");
  await page.getByRole("button", { name: "Show" }).click();
  await expect(page.getByText("Nothing in the log fits.")).toBeVisible();
  await expect(page.getByLabel("Kind")).toHaveValue("task");
  await expectGoodPage(page);
  await page.goBack();
  await expect(page.getByRole("link", { name: "Newest" })).toBeVisible();
});

test("signing out ends the session, and the way back works", async ({ page }) => {
  await open(page, "/");
  await page.getByRole("button", { name: "Sign out of Dobby" }).click();
  await expect(page.getByText("You are signed out of Dobby.")).toBeVisible();
  await expectGoodPage(page);
  expect((await page.context().cookies(DOBBY)).filter((one) => one.name.includes("session"))).toEqual([]);
  await page.getByRole("link", { name: "Sign in again" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Status" })).toBeVisible();
});
