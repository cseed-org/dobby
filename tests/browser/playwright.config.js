import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  globalSetup: "./setup.js",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // Each test runs its own Dobby. A test that only passes the second time is a fault.
  retries: 0,
  // macOS has only one local address, so two clubs would take each other's ports there.
  workers: process.platform === "darwin" ? 1 : process.env.CI ? 4 : 2,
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
    // Safari's engine. CI runs it on a Mac, where it treats cookies in a frame as Safari does.
    { name: "webkit", use: { ...devices["Desktop Safari"] } },
  ],
});
