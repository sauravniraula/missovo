import { defineConfig, devices } from "@playwright/test";

const port = Number(process.env.OPENTELEX_PORT ?? 1420);

export default defineConfig({
  testDir: ".",
  // Per port: a run clears its own folder, not that of another run.
  outputDir: `../../test-results/${port}`,
  // Generous on purpose: builds often run next to these.
  timeout: 60_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  reporter: "list",
  use: { baseURL: `http://localhost:${port}`, trace: "retain-on-failure" },
  projects: [
    { name: "webkit", use: { ...devices["Desktop Safari"], viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 } },
  ],
  webServer: {
    command: `npm run dev -- --port ${port}`,
    cwd: "../..",
    url: `http://localhost:${port}`,
    env: { OPENTELEX_TEST: "1" },
    reuseExistingServer: true,
  },
});
