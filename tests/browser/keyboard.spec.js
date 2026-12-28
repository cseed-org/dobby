// Without a mouse.
import { expect, open, test } from "./club.js";

const focused = (where) =>
  where.evaluate(async () => {
    const one = document.activeElement;
    if (!one || one === document.body) return null;
    const { outlineStyle, outlineWidth } = getComputedStyle(one);
    // Also counts what a box that scrolls hides. Some browsers scroll there a moment later.
    const seen = await new Promise((resolve) => {
      const done = (is) => {
        observer.disconnect();
        resolve(is);
      };
      const observer = new IntersectionObserver((entries) => entries.at(-1).isIntersecting && done(true));
      observer.observe(one);
      setTimeout(done, 2000, false);
    });
    return {
      what: one.outerHTML.slice(0, 160),
      index: [...document.querySelectorAll("*")].indexOf(one),
      seen,
      ring: outlineStyle !== "none" && parseFloat(outlineWidth) >= 2,
    };
  });

test("Tab reaches everything, in order, and shows where it is", async ({ page, browserName }) => {
  // Safari leaves out links unless its settings say otherwise. With Option, Tab reaches them always.
  const next = browserName === "webkit" ? "Alt+Tab" : "Tab";
  for (const path of ["/", "/settings", "/audit"]) {
    await open(page, path);
    const all = await page.evaluate(() => {
      const every = [...document.querySelectorAll("*")];
      return [...document.querySelectorAll("a[href], button, input:not([type=hidden]), select, textarea, summary, [tabindex='0']")]
        .filter((one) => one.checkVisibility())
        .map((one) => every.indexOf(one));
    });
    const reached = [];
    for (let press = 0; press < all.length * 3 && reached.at(-1) !== all.at(-1); press++) {
      await page.keyboard.press(next);
      const now = await focused(page);
      if (!now) continue;
      expect(now, now.what).toMatchObject({ ring: true, seen: true });
      if (reached.at(-1) !== now.index) reached.push(now.index);
    }
    expect(all.filter((one) => !reached.includes(one)), `left out on ${path}`).toEqual([]);
    expect(reached, "in order").toEqual([...reached].sort((a, b) => a - b));
  }
});

test("a setting is changed and saved", async ({ page }) => {
  await open(page, "/settings");
  const roles = page.locator("#roles");
  await roles.locator("summary").focus();
  await page.keyboard.press("Enter");
  await expect(roles.getByText("Can ask Dobby questions in chat.")).toBeVisible();

  const role = roles.getByLabel("Members");
  await role.focus();
  await page.keyboard.type("Dir");
  await expect(role).toHaveValue("Director");
  await roles.getByRole("button", { name: "Save" }).focus();
  await page.keyboard.press("Enter");
  await expect(roles.getByRole("status")).toHaveText("Saved.");
  await expect(role).toHaveValue("Director");

  const channel = page.locator("#memory").getByLabel("team-30");
  await channel.focus();
  await page.keyboard.press("Space");
  await expect(channel).toBeChecked();
  await page.keyboard.press("Enter");
  await expect(page.locator("#memory").getByRole("status")).toHaveText("Saved.");
  await expect(channel).toBeChecked();
});

test("the lists of links jump", async ({ page }) => {
  await open(page, "/settings");
  await page.getByRole("navigation", { name: "Groups of settings" }).getByRole("link", { name: "Posts" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 2, name: "Posts" })).toBeInViewport();
});
