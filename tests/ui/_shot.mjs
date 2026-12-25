import { webkit } from "@playwright/test";
const [port, out, w = 1440, h = 900] = process.argv.slice(2);
const b = await webkit.launch();
for (const theme of ["light", "dark"]) {
  const p = await b.newPage({ viewport: { width: +w, height: +h }, deviceScaleFactor: 2, colorScheme: theme });
  await p.goto(`http://localhost:${port}/?demo=empty`); await p.waitForTimeout(900); await p.screenshot({ path: `${out}/welcome-${theme}-${w}.png` });
  await p.goto(`http://localhost:${port}/`);
  await p.getByRole("option").first().click();
  await p.waitForTimeout(700);
  await p.screenshot({ path: `${out}/design-${theme}-${w}.png` });
}
await b.close();
