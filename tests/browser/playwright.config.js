import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  globalSetup: "./setup.js",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // Each test runs its own Dobby. A test that only passes the second time is a fault.
  retries: 0,
  workers: process.env.CI ? 4 : 2,
  timeout: 60_000,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: {
    ignoreHTTPSErrors: true,
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "firefox", use: { ...devices["Desktop Firefox"] } },
    // The engine of Safari, as built for Linux. Safari on a Mac or an iPhone can still differ.
    { name: "webkit", use: { ...devices["Desktop Safari"] } },
  ],
});
