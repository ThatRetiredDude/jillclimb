import assert from "node:assert/strict";
import { once } from "node:events";
import { readdirSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { extname, resolve } from "node:path";
import { after, test } from "node:test";
import { pathToFileURL } from "node:url";
import { button, saved, submit, variable } from "./browser_steps.mjs";
import {
  clickTargets,
  gestures,
  keyedButtons,
  repeatedClick,
  shiftedAction,
  toggleClicks,
} from "./gestures_test.mjs";
import { timeline } from "./timeline_test.mjs";

// Serve exactly the published files on a private origin. The worker, Wasm
// and IndexedDB follow the real page's loading and persistence paths.
const [, , site, driver, chrome] = process.argv;
const { chromium } = await import(pathToFileURL(resolve(driver)));
const files = new Map(
  readdirSync(site).map(name => [
    "/" + name,
    readFileSync(resolve(site, name)),
  ]),
);
const types = {
  ".css": "text/css",
  ".html": "text/html",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".wasm": "application/wasm",
};
const server = createServer((req, res) => {
  const path = req.url.split("?", 1)[0];
  const file = path === "/" ? "/index.html" : path;
  if (!files.has(file)) return res.writeHead(404).end();
  res.setHeader("Content-Type", types[extname(file)] ?? "text/plain");
  res.end(files.get(file));
}).listen(0, "127.0.0.1");
await once(server, "listening");
server.unref();
const url = `http://127.0.0.1:${server.address().port}/`;
const browser = await chromium.launch({ executablePath: resolve(chrome) });
after(async () => {
  await browser.close();
  server.close();
});

for (const scenario of [
  gestures,
  keyedButtons,
  repeatedClick,
  shiftedAction,
  clickTargets,
  toggleClicks,
  timeline,
  repositoryLink,
  diagnostics,
  atlas,
  recovery,
  staleTab,
]) {
  test(scenario.name, async t => {
    const context = await browser.newContext();
    t.after(() => context.close());
    const errors = [];
    context.on("weberror", error => errors.push(error.error().message));
    const page = await context.newPage();
    try {
      await page.goto(url);
      await saved(page, 0, 2);
      await scenario(page);
      assert.deepEqual(errors, []);
    } catch (error) {
      for (const tab of context.pages()) {
        t.diagnostic(
          (await tab.locator("#status, #branch-toggle, #hint")
            .allTextContents()).join(" ").replace(/\s+/g, " "),
        );
      }
      for (const message of errors) t.diagnostic(message);
      throw error;
    }
  });
}

// Opening GitHub keeps the draft and gives the new tab no opener or referrer.
async function repositoryLink(page) {
  await page.setViewportSize({ width: 360, height: 740 });
  const repository = "https://github.com/openai/jillclimb";
  const link = page.getByRole("link", { name: /GitHub/ });
  assert.ok(await link.isVisible());
  const box = await link.boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 360);
  assert.equal(await link.getAttribute("href"), repository);
  await page.context().route("https://github.com/**", route => route.fulfill());
  const input = page.getByRole("textbox", { name: "JavaScript input" });
  await input.fill("6 * 7");
  const [tab] = await Promise.all([
    page.waitForEvent("popup"),
    link.press("Enter"),
  ]);
  assert.equal(tab.url(), repository);
  assert.equal(await tab.evaluate(() => window.opener), null);
  assert.equal(await tab.evaluate(() => document.referrer), "");
  assert.equal(await input.inputValue(), "6 * 7");
}

// The packaged worker and transcript keep the scanner cause across turns.
async function diagnostics(page) {
  for (const [source, reason] of [
    ['/* λ */ "\\xGG"', "invalid string escape"],
    ['/* λ */ "unfinished', "unterminated string or template"],
  ]) {
    await submit(page, source);
    await page.getByText("JavaScript syntax error at byte 9: " + reason, {
      exact: true,
    }).waitFor();
  }
  await submit(page, "6 * 7");
  await page.locator("article pre").filter({ hasText: /^42$/ }).waitFor();
}

// Pinning commits the dirty note first. Atlas navigation, checkpoint
// navigation and reload must agree without escaping or replaying the note.
async function atlas(page) {
  await button(page, "Demos").click();
  await button(page, /^Atlas Explore/).click();
  await saved(page, 1, 2);
  await button(page, "Desert").click();
  await saved(page, 1, 3);
  await button(page, "Violet Gulch").click();
  await saved(page, 1, 4);
  const note = page.getByRole("textbox", { name: "Field note" });
  const text = "東の空 🪂\n\"\\ <script> & ".repeat(13);
  await note.fill(text);
  await button(page, "☆ Pin stop").click();
  await saved(page, 1, 6);
  await button(page, "Atlas back").click();
  await saved(page, 1, 7);
  await variable(page, "place", "\"Desert\"");
  await button(page, "Atlas forward").click();
  await saved(page, 1, 8);
  await page.reload();
  await saved(page, 1, 8);
  await variable(page, "place", "\"Violet Gulch\"");
  assert.equal(await note.inputValue(), text);
  assert.equal(
    await button(page, "★ Pinned").getAttribute("aria-pressed"),
    "true",
  );
  await note.fill("Different note");
  await button(page, /^Branches:/).click();
  await saved(page, 1, 9);
  await page.locator("#scrub:focus").waitFor();
  await page.keyboard.press("ArrowLeft");
  await saved(page, 1, 8, 9);
  await page.keyboard.press("Escape");
  assert.equal(await note.inputValue(), text);
}

// Rejected renders preserve the draft, cursor and live handlers. Stop
// discards both a running callback and any repeats queued behind it.
async function recovery(page) {
  const invalid = "<script>oops</script>";
  await submit(page, invalid);
  await page.getByText(/unsupported window element: script/).waitFor();
  await saved(page, 0, 2);
  assert.equal(
    await page.getByRole("textbox", { name: "JavaScript input" }).inputValue(),
    invalid,
  );
  await submit(
    page,
    `
    var count = 0;
    <div>
      <button onClick={() => {count++; while (true) {}}}>Spin</button>
      <button onClick={() => count++}>Normal</button>
    </div>
  `,
  );
  await saved(page, 0, 3);
  await button(page, "Normal").click();
  await saved(page, 0, 4);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 3, 4);
  await button(page, "Spin").dblclick();
  await button(page, /Stop$/).click();
  await page.getByText(/Stopped\. Restored/).waitFor();
  await saved(page, 0, 3, 4);
  await variable(page, "count", "0");
  await button(page, "Normal").click();
  await saved(page, 1, 4);
  await variable(page, "count", "1");
}

// Two real tabs share a revision. The stale write must stay local and
// disclose the conflict, even if it picked the same checkpoint number.
async function staleTab(page) {
  const stale = await page.context().newPage();
  await stale.goto(url);
  await saved(stale, 0, 2);
  await button(page, "Climb +10").click();
  await saved(page, 0, 3);
  await button(stale, "Descend −10").click();
  await stale.getByText("Not saved", { exact: true }).waitFor();
  assert.match(await stale.locator("#hint").innerText(), /another tab/);
  await variable(stale, "altitude", "30");
  await stale.reload();
  await saved(stale, 0, 3);
  await variable(stale, "altitude", "50");
}
