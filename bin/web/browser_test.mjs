import assert from "node:assert/strict";
import { once } from "node:events";
import { readdirSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { extname, resolve } from "node:path";
import { after, test } from "node:test";
import { pathToFileURL } from "node:url";
import {
  competingFutures,
  depthLayout,
  independentRepls,
  independentStop,
  returnToMain,
  singleRepl,
  sixRepls,
} from "./branch_repls_test.mjs";
import {
  button,
  differenceJump,
  fixedViewport,
  focusRepl,
  fullyVisible,
  reachable,
  repl,
  replBox,
  replStep,
  rewindToFirst,
  showTiles,
  saved,
  showsDifferences,
  submit,
  variable,
} from "./browser_steps.mjs";
import {
  climbScenery,
  climbSource,
  controlRow,
  sourceHistory,
} from "./climb_test.mjs";
import {
  clickTargets,
  gestures,
  keyedButtons,
  repeatedClick,
  shiftedAction,
  toggleClicks,
} from "./gestures_test.mjs";
import {
  branchWindows,
  compareLineages,
  compareSameResult,
  firstDifference,
  foldedTimeline,
  longInlinePath,
  timeline,
} from "./timeline_test.mjs";
import { trailAssets } from "./trail_assets_test.mjs";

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
  ".webp": "image/webp",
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

register(introDismissal, {
  fresh: true,
  leaveIntro: true,
  viewport: { width: 320, height: 568 },
});
register(firstVisit, { fresh: true });
register(tabIconFollowsTheme, { fresh: true, colorScheme: "light" });
register(climbScenery, { fresh: true });
register(trailAssets, { fresh: true });
register(climbSource, { fresh: true });
register(runtimeDisclosure, { fresh: true });
register(previewBounds, { fresh: true, viewport: { width: 1383, height: 740 } });
register(steadyToolbar, { fresh: true });
register(firstVisitOnPhone, {
  fresh: true,
  hasTouch: true,
  viewport: { width: 375, height: 667 },
});
for (const scenario of [
  sourceHistory,
  gestures,
  keyedButtons,
  repeatedClick,
  shiftedAction,
  clickTargets,
  toggleClicks,
  timeline,
  foldedTimeline,
  longInlinePath,
  firstDifference,
  compareLineages,
  compareSameResult,
  branchWindows,
  singleRepl,
  returnToMain,
  sixRepls,
  depthLayout,
  independentRepls,
  independentStop,
  competingFutures,
  projectLinks,
  diagnostics,
  fieldHistory,
  workerBookmark,
  recovery,
  staleTab,
]) {
  register(scenario, { hasTouch: scenario === singleRepl });
}

function register(scenario, { fresh = false, leaveIntro = false, ...contextOptions }) {
  test(scenario.name, async t => {
    const context = await browser.newContext(contextOptions);
    t.after(() => context.close());
    const errors = [];
    context.on("weberror", error => errors.push(error.error().message));
    const page = await context.newPage();
    try {
      if (!fresh) await twoStepHistory(page);
      await page.goto(url);
      if (!fresh) await saved(page, 0, 2);
      else if (!leaveIntro) await button(intro(page), "Got it").click();
      await scenario(page);
      assert.deepEqual(errors, []);
    } catch (error) {
      for (const tab of context.pages()) {
        const cursor = await tab.locator("#scrub")
          .evaluateAll(els => els[0]?.ariaValueText);
        if (cursor) t.diagnostic(cursor);
        t.diagnostic(
          (await tab.locator("#status, #hint")
            .allTextContents()).join(" ").replace(/\s+/g, " "),
        );
        const cards = tab.getByRole("region", { name: "Saved panes" })
          .getByRole("figure");
        const states = await cards.evaluateAll(cards => cards.map(c => [
          c.ariaLabel,
          c.querySelector("[aria-busy=true]") ? "busy" : "idle",
          c.querySelector('input[type="range"]')?.ariaValueText,
          c.querySelector(".session-note")?.textContent,
        ].filter(Boolean).join(" ")));
        states.forEach(state => t.diagnostic(state));
      }
      for (const message of errors) t.diagnostic(message);
      throw error;
    }
  });
}

const openWorker = page =>
  page.evaluateHandle(() => new Worker("worker.js", { type: "module" }));

function exchange(worker, message) {
  return worker.evaluate((w, message) =>
    new Promise((resolve, reject) => {
      w.onerror = e => reject(new Error(e.message));
      w.onmessage = ({ data }) => resolve(data);
      w.postMessage(message);
    }), message);
}

async function twoStepHistory(page) {
  // A returning visitor can have their own version of Climb. Starting
  // partway up lets either button take the first step from the same state.
  await page.goto(new URL("conformance.json", url).href);
  const [blank, climb] = await page.evaluate(html => {
    const doc = new DOMParser().parseFromString(html, "text/html");
    const cells = doc.getElementById("example").content.querySelectorAll("code");
    return Array.from(cells, cell => cell.textContent);
  }, files.get("/index.html").toString());
  const edited = climb.replace(/^var altitude = 0;/, "var altitude = 40;");
  assert.notEqual(edited, climb);
  const worker = await openWorker(page);
  const reply = await exchange(worker, {
    type: "init",
    sources: [blank, "// Open Climb\n" + edited],
  });
  assert.equal(reply.type, "state", reply.message);
  assert.ifError(reply.warning);
  assert.equal(reply.turns.length, 2);
}

const intro = page => page.getByRole("dialog", { name: "A REPL you can rewind" });

async function introDismissal(page) {
  // The cabin is already running behind the modal, with Main at zero.
  const modal = intro(page).and(page.locator(":modal:focus-within"));
  await reachable(button(modal, "Got it"), "intro on a small screen");
  await saved(page, 0, 3);
  const cabin = page.locator('#stage [aria-label="Ascent: 0%"]');
  await cabin.waitFor();

  // Loading the page doesn't count as reading the intro. Escape does.
  await page.reload();
  await modal.waitFor();
  await page.keyboard.press("Escape");
  await intro(page).waitFor({ state: "hidden" });
  await page.reload();
  await saved(page, 0, 3);
  assert.ok(await intro(page).isHidden());
  await fullyVisible(cabin, "cabin after leaving the intro");
}

async function runtimeDisclosure(page) {
  await saved(page, 0, 3);
  const inspector = page.locator("#inspector");
  const summary = inspector.locator("summary", { hasText: "Fuel & memory" });
  const metrics = inspector.locator(".metrics");
  const fuel = inspector.locator("#fuel strong");
  const marker = () =>
    inspector.locator("#fuel .metric-cursor").getAttribute("d");
  const variables = inspector.getByRole("region", { name: "Global variables" });

  // The collapsed inspector gives the chart space back to Variables.
  await fullyVisible(summary, "cost disclosure");
  assert.ok(await metrics.isHidden());
  const collapsed = await variables.boundingBox();
  await summary.press("Enter");
  for (const id of ["fuel", "memory"]) {
    const metric = inspector.locator("#" + id);
    await fullyVisible(metric.locator("svg"), id + " chart");
    assert.match(await metric.locator("strong").innerText(), /\d/);
  }
  assert.ok((await variables.boundingBox()).height < collapsed.height);

  // An open chart follows the cursor through a scrub and reload.
  const tipFuel = await fuel.innerText(), tipMarker = await marker();
  await page.getByRole("slider", { name: "Branch checkpoint" }).press("ArrowLeft");
  await saved(page, 0, 2, 3);
  assert.ok(await metrics.isVisible());
  const earlier = await fuel.innerText();
  assert.notEqual(earlier, tipFuel);
  assert.notEqual(await marker(), tipMarker);
  await page.reload();
  await saved(page, 0, 2, 3);
  assert.ok(await metrics.isVisible());
  assert.equal(await fuel.innerText(), earlier);

  // Closing is also remembered. Reopening shows the newly selected step.
  await summary.press("Space");
  await button(page, "Next checkpoint").click();
  await saved(page, 0, 3);
  await page.reload();
  await saved(page, 0, 3);
  assert.ok(await metrics.isHidden());
  await summary.click();
  assert.equal(await fuel.innerText(), tipFuel);
  assert.equal(await marker(), tipMarker);
}

async function steadyToolbar(page) {
  // A guest click leaves toolbars steady until the checkpoint changes.
  // Sample in the click's task, before a worker reply can arrive.
  async function click(guest) {
    const { before, during } = await guest.evaluate(el => {
      el.focus();
      const sample = () => {
        const buttons = document.querySelectorAll(
          ":is(header, .transport, .window-bar, .saved-bar, .frame-history)"
            + " button, .branch-end",
        );
        const visible = {};
        for (const b of buttons) {
          if (!b.checkVisibility()) continue;
          const { color, backgroundColor, opacity } = getComputedStyle(b);
          const key = b.id || b.dataset.lineage || b.ariaLabel || b.innerText;
          visible[key] = { color, backgroundColor, opacity, text: b.innerText };
        }
        return visible;
      };
      const before = sample();
      el.click();
      return { before, during: sample() };
    });
    assert.deepEqual(during, before);
    return before;
  }

  await saved(page, 0, 3);
  await click(button(page, "Climb +10"));
  await saved(page, 0, 4);
  const tip = await click(button(page, "Climb +10"));
  await saved(page, 0, 5);
  await page.getByRole("slider", { name: "Branch checkpoint" }).press("ArrowLeft");
  await saved(page, 0, 4, 5);
  const editor = page.locator("#input");
  await editor.fill("altitude");
  const past = await click(button(page, "Descend −10"));
  assert.notDeepEqual(past.next, tip.next, "Next distinguishes the tip");
  assert.notDeepEqual(
    past["edit-jsx"],
    tip["edit-jsx"],
    "Edit JSX distinguishes a draft",
  );
  await saved(page, 2, 5);
  assert.equal(await editor.inputValue(), "altitude");

  // The intro's four actions take the fork back to the cabin
  // while the map still shows the climb to 20 on Main.
  await page.getByRole("img", { name: "Ascent: 0%" }).waitFor();
  const main = button(page, /^Inspect Main\./);
  await main.getByText("altitude 10 → 20").waitFor();

  await replBox(page, "Main").check();
  await click(button(repl(page, "Fork 2"), "Climb +10"));
  await saved(page, 2, 6);
}

// The workspace strip stays still. Docking a map changes the width
// available to the local clock, but leaves it at the top of its REPL.
async function steadyHistoryControls(page) {
  const strip = page.getByRole("navigation", { name: "Show REPL" });
  const buttons = strip.getByRole("button");
  const boxes = controls => controls.evaluateAll(els =>
    els.map(el => el.getBoundingClientRect().toJSON())
  );
  const before = await boxes(buttons);
  const heading = await button(page, "Preview for Main").boundingBox();
  assert.ok(before.every(r => r.top >= 0 && r.bottom <= heading.y));
  const clock = page.getByRole("group", { name: "Checkpoint controls" });
  const steps = clock.getByRole("button").or(clock.getByRole("slider"));
  const initial = await boxes(steps);
  const { y } = await clock.boundingBox();
  for (const target of ["Branches", "Preview for Main"]) {
    await button(page, target).click();
    assert.deepEqual(await boxes(buttons), before);
    assert.equal((await clock.boundingBox()).y, y, "timeline stays at the top");
    if (target === "Preview for Main") assert.deepEqual(await boxes(steps), initial);
    await button(page, target).click();
    assert.deepEqual(await boxes(steps), initial);
  }
}

async function tabIconFollowsTheme(page) {
  // The linked icon must decode under the page's image policy and paint
  // the header's accent at tab size, including after a theme switch.
  const paintsAccent = () =>
    page.locator('link[rel~="icon"]').evaluate(async link => {
      const icon = new Image();
      icon.src = link.href;
      await icon.decode();
      const ctx = new OffscreenCanvas(16, 16).getContext("2d");
      ctx.drawImage(icon, 0, 0, 16, 16);
      const pixels = ctx.getImageData(0, 0, 16, 16);
      ctx.fillStyle = getComputedStyle(document.querySelector(".mark")).color;
      ctx.fillRect(0, 0, 1, 1);
      const [accent] = new Uint32Array(ctx.getImageData(0, 0, 1, 1).data.buffer);
      return new Uint32Array(pixels.data.buffer).includes(accent);
    });
  assert.ok(await paintsAccent(), "light theme favicon");
  await button(page, "Switch to dark mode").click();
  assert.ok(await paintsAccent(), "dark theme favicon");
}

async function firstVisit(page) {
  const stage = page.locator("#stage");
  const pane = page.getByRole("navigation", { name: "Branches" });
  async function welcome() {
    // Both paths are ready as soon as the visitor closes the intro.
    // Reset restores the scene without reopening the modal.
    await saved(page, 0, 3);
    assert.ok(await intro(page).isHidden());
    const scene = stage.getByRole("img", { name: "Ascent: 0%" });
    await fullyVisible(scene, "solo Main");
    await fixedViewport(stage);
    await reachable(stage.getByRole("button"), "solo Main controls");
    await variable(page, "altitude", "0");
    assert.ok(await button(stage, "Descend −10").isDisabled());
    const paths = pane.getByRole("checkbox");
    await fullyVisible(paths, "starter paths");
    assert.equal(await paths.count(), 2);
    assert.ok(await replBox(page, "Main").isChecked());
    assert.ok(!(await replBox(page, "Fork 1").isChecked()));
    assert.ok(await button(page, /^Tiles · /).isHidden());
    const fork = button(pane, /^Inspect Fork 1\..*From Main, checkpoint 02,/);
    assert.ok(await fork.getByText("altitude 0 → 10").isVisible());
  }
  await welcome();
  await steadyHistoryControls(page);

  // aria-disabled alone wouldn't stop a real pointer click from
  // leaving Main on screen with an empty checkbox.
  const mainPick = replBox(page, "Main");
  assert.ok(await mainPick.isDisabled());
  await mainPick.click({ force: true });
  assert.ok(await mainPick.isChecked());
  await fullyVisible(stage.getByRole("img"), "Main after clicking its last check");

  // From the same cabin, Main reads the altitude and Fork 1 starts up.
  await replBox(page, "Fork 1").check();
  assert.ok(await mainPick.isEnabled());
  await differenceJump(page, 3).click();
  await showsDifferences(
    page,
    ["Main", "altitude", "0"],
    ["Fork 1", "Climb +10", "altitude 0 → 10"],
  );
  for (const name of ["Main", "Fork 1"]) {
    const guest = repl(page, name).getByRole("region", { name: name + " window" });
    await fixedViewport(guest);
    await fullyVisible(guest.getByRole("img", { name: /^Ascent:/ }), name + " trail");
    await reachable(guest.getByRole("button"), name + " controls");
  }

  // Continue the seeded fork and reopen the VM from disk.
  await focusRepl(page, "Fork 1");
  await button(stage, "Climb +10").click();
  await saved(page, 1, 4);
  await page.reload();
  await saved(page, 1, 4);
  await variable(page, "altitude", "20");
  assert.ok(await pane.isHidden());

  // Rewinding to step 01 gives a blank REPL and keeps the draft.
  const editor = page.locator("#input"), draft = "typeof altitude";
  await editor.fill(draft);
  await showTiles(page);
  await replStep(page, "Fork 1", 4);
  await repl(page, "Fork 1").getByRole("slider").press("Home");
  await replStep(page, "Fork 1", 1, 4);
  await focusRepl(page, "Fork 1");
  await saved(page, 1, 1, 4);
  assert.ok(await stage.getByRole("img").isHidden());
  assert.equal(await editor.inputValue(), draft);

  // A deliberate blank checkpoint is a valid place to resume.
  await page.reload();
  await saved(page, 1, 1, 4);
  assert.ok(await stage.getByRole("img").isHidden());
  await submit(page, "var hasClimb = 'altitude' in globalThis");
  await saved(page, 2, 2);
  await variable(page, "hasClimb", "false");

  await button(page, "Reset").click();
  await button(page.getByRole("dialog"), "Delete and reset").click();
  await welcome();
  await replBox(page, "Fork 1").check();
  await replStep(page, "Fork 1", 3, 3);
}

async function firstVisitOnPhone(page) {
  // The map stays one tap away so it doesn't cover the live demo.
  await saved(page, 0, 3);
  const stage = page.locator("#stage");
  const scene = stage.getByRole("img", { name: "Ascent: 0%" });
  await fullyVisible(scene, "opening scene");
  await fullyVisible(stage.getByRole("button"), "Climb controls");
  await steadyHistoryControls(page);

  // Rewrapping keeps the latest input and result visible, but doesn't pull a
  // reader away from earlier code they've scrolled back to.
  const phone = page.viewportSize(), wide = { width: 1383, height: 960 };
  const log = page.locator("#log"), steps = log.getByRole("button");
  const reading = steps.last().or(log.locator("pre").filter({ hasText: /^0$/ }));
  assert.equal(await reading.count(), 2);
  await fullyVisible(reading, "opening altitude");
  for (const end of [true, false]) {
    await page.setViewportSize(wide);
    await (await log.elementHandle()).waitForElementState("stable");
    const row = end ? reading : steps.first();
    await log.evaluate((el, end) => {
      el.scrollTop = end ? el.scrollHeight : 0;
    }, end);
    await fullyVisible(row, "before rewrap");
    await page.setViewportSize(phone);
    await fullyVisible(row, "after rewrap");
  }

  // The shortest inspector leaves room to tap the disclosure in either state.
  await page.setViewportSize({ width: 320, height: 568 });
  await button(page, "Variables").tap();
  const costs = page.getByText("Fuel & memory", { exact: true });
  assert.ok((await costs.boundingBox()).height >= 44);
  await costs.tap();
  for (const [width, height] of [[320, 568], [520, 320], [844, 390]]) {
    await page.setViewportSize({ width, height });
    // Below the page's 350px minimum height, inspect from the bottom.
    await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
    const size = `${width}×${height}`;
    const runtime = await page.locator("#runtime").boundingBox();
    const footer = await page.locator(".project-footer").boundingBox();
    assert.ok(runtime.y + runtime.height <= footer.y + 1, "footer below costs at " + size);
    await reachable(button(page, "Main"), "pinned Main at " + size);
    await fullyVisible(page.locator("#runtime"), "expanded costs at " + size);
    await fullyVisible(page.locator("#variables .binding").first(), "binding at " + size);
    await fixedViewport(stage);
    await reachable(stage.getByRole("button"), "Climb controls with costs at " + size);
    await controlRow(stage);
  }
  await costs.tap();
  await fullyVisible(costs, "collapsed costs");
  await page.setViewportSize(phone);

  const pane = page.getByRole("navigation", { name: "Branches" });
  assert.ok(await pane.isHidden());
  await button(page, "Branches").tap();
  await replBox(page, "Fork 1").waitFor();
}

async function previewBounds(page) {
  // Check targets before any click could scroll them into view. The
  // smallest full-width preview leaves little height for the control row.
  await saved(page, 0, 3);
  await button(page, "Branches").click();
  const stage = page.locator("#stage");
  const controls = stage.getByRole("button");
  const split = page.getByRole("separator", { name: "Window height" });
  const { x, y, width, height } = await split.boundingBox();
  await page.mouse.move(x + width / 2, y + height / 2);
  await page.mouse.down();
  await page.mouse.move(x + width / 2, 0);
  await page.mouse.up();
  assert.equal(
    await split.getAttribute("aria-valuenow"),
    await split.getAttribute("aria-valuemin"),
  );
  const shallow = await stage.boundingBox();
  await fixedViewport(stage);
  await fullyVisible(stage.getByRole("img", { name: "Ascent: 0%" }), "shallow trail");
  await fullyVisible(stage.getByRole("heading"), "shallow altitude");
  await reachable(controls, "shallow Climb controls");

  await button(stage, "Climb +10").click();
  await saved(page, 0, 4);
  await fixedViewport(stage);
  await fullyVisible(stage.getByRole("img", { name: "Ascent: 10%" }), "after climbing");
  await reachable(controls, "Climb controls after repaint");

  // Percentage transforms use the guest's own height.
  await submit(page, '<section style={{ transform: "translateY(100%)" }}><button>Hi</button></section>');
  await saved(page, 0, 5);
  await reachable(button(stage, "Hi"), "content-sized section");

  // An oversized guest can provide its own scroller without moving
  // the host viewport, even to reveal an offscreen focused button.
  await submit(page, `<div style={{ width: 3000, height: 3000 }}>
    <section style={{ height: 40, overflow: "auto" }}>
      <div style={{ height: 600 }}>Scrollable list</div>
    </section>
    <button style={{ marginTop: 2000 }}>Offscreen</button>
  </div>`);
  await saved(page, 0, 6);
  const list = stage.locator("section");
  assert.ok(await list.evaluate(el => {
    el.scrollTop = 80;
    return el.scrollTop === 80;
  }), "guest list can scroll");
  await button(stage, "Offscreen").focus();
  await fixedViewport(stage);
  assert.deepEqual(await stage.boundingBox(), shallow, "guest cannot grow the preview");

  // The same oversized guest stays fixed in Tiles. Scrolling the
  // workspace to another tile must leave its controls reachable.
  await button(page, "Branches").click();
  await replBox(page, "Fork 1").check();
  const tile = repl(page, "Main").getByRole("region", { name: "Main window" });
  await button(tile, "Offscreen").focus();
  await fixedViewport(tile);
  const fork = repl(page, "Fork 1");
  await fork.scrollIntoViewIfNeeded();
  const climb = fork.getByRole("region", { name: "Fork 1 window" });
  await fixedViewport(climb);
  await reachable(climb.getByRole("button"), "Climb beside oversized guest");
}

async function workerBookmark(page) {
  // Use the published worker to exercise clients of both protocols.
  const worker = await openWorker(page);
  const solo = { type: "focus", session: "solo" };
  const child = { type: "focus", session: "child" };
  const here = { index: 2, branch: 0 };
  const fork = { index: 3, branch: 1 };
  const rewind = { index: 2, branch: 1 };
  const invalid = { ...solo, index: 3, branch: 0 };
  for (const [message, expected] of [
    [{ type: "init" }, { index: 1, branch: 0 }],
    [{ type: "run", source: "altitude += 1" }, here],
    [{ ...solo, ...here }, { type: "focused", ...here }],
    [{ ...child, ...here }, { type: "focused", ...here }],

    // Fork at the tip. Both evaluations must use the saved 41.
    [{ type: "run", session: "child", fork: true, source: "altitude += 10" },
      { ...fork, turn: { output: { completion: "51" } } }],
    [{ type: "run", session: "solo", source: "altitude *= 2" },
      { branch: 0, turn: { output: { completion: "82" } } }],
    // The child stays active for both unnamed calls and a cold load.
    [{ type: "cancel" }, { ...fork, cancelled: false }],
    [{ type: "init" }, fork],

    // Save a shared checkpoint on the child's path. Asking Main to
    // visit a step it doesn't own must leave that bookmark intact.
    [{ ...child, ...rewind }, { type: "focused", ...rewind }],
    [invalid, { type: "focused" }],
  ]) {
    const reply = await exchange(worker, message);
    assert.equal(!!reply.message, message === invalid, reply.message);
    assert.partialDeepStrictEqual(reply, expected, JSON.stringify(message));
  }
  await page.reload();
  await saved(page, 1, 3, 4);
  await variable(page, "altitude", "41");
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 4);
  await variable(page, "altitude", "51");
}

async function projectLinks(page) {
  const width = 320;
  await page.setViewportSize({ width, height: 740 });
  const links = page.getByRole("navigation", { name: "Project links" });

  // Visitors with saved work can read the intro without resetting anything.
  assert.ok(await intro(page).isHidden());
  const input = page.getByRole("textbox", { name: "JavaScript input" });
  await input.fill("6 * 7");
  await button(page, "About this demo").click();
  await button(intro(page), "Got it").click();
  await saved(page, 0, 2);
  assert.equal(await input.inputValue(), "6 * 7");
  await variable(page, "altitude", "40");

  // The link identifies the engine report and opens it at the original URL.
  const name = "Engine comparison";
  await links.getByRole("link", { name }).click();
  const report = page.getByRole("dialog", { name });
  await report.waitFor();
  assert.equal(new URL(page.url()).hash, "#compare");
  await button(report, "Close").click();
  await report.waitFor({ state: "hidden" });

  // Opening GitHub keeps the draft and gives the new tab no opener or referrer.
  const repository = "https://github.com/openai/jillclimb";
  const link = links.getByRole("link", { name: /GitHub/ });
  assert.ok(await link.isVisible());
  const box = await link.boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= width);
  assert.equal(await link.getAttribute("href"), repository);
  await page.context().route("https://github.com/**", route => route.fulfill());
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

// Rewinding the click should leave the text in the field but clear
// the receipt. This distinguishes the change event from the click.
async function fieldHistory(page) {
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(page, `function Form() {
    const [draft, edit] = React.useState("");
    const [sent, send] = React.useState("");
    return <div>
      <label htmlFor="draft">Message</label>
      <textarea id="draft" value={draft} onChange={e => edit(e.target.value)} />
      <button onClick={() => send(draft)}>Send</button>
      <pre style={{ maxHeight: "3lh", overflow: "auto" }}>{sent}</pre>
    </div>;
  }
  <Form />`);
  await saved(page, 1, 2);
  const stage = page.locator("#stage");
  const message = stage.getByRole("textbox", { name: "Message" });
  const text = "東の空 🪂\n\"\\ <script> & ".repeat(13);
  const receipt = guest => guest.locator("pre").textContent();
  await message.fill(text);
  await button(stage, "Send").click();
  await saved(page, 1, 4);
  assert.equal(await receipt(stage), text);
  await button(page, "Previous checkpoint").click();
  await saved(page, 1, 3, 4);
  assert.equal(await message.inputValue(), text);
  assert.equal(await receipt(stage), "");
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 4);
  await page.reload();
  await saved(page, 1, 4);
  assert.equal(await message.inputValue(), text);
  assert.equal(await receipt(stage), text);
  await message.fill("Different message");
  await message.blur();
  await saved(page, 1, 5);
  const branches = button(page, "Branches");
  const pane = page.getByRole("navigation", { name: "Branches" });
  await page.getByRole("slider", { name: "Branch checkpoint" }).press("ArrowLeft");
  await saved(page, 1, 4, 5);
  assert.equal(await message.inputValue(), text);

  // Opening and closing the explorer, reading another branch and
  // unfolding history leave the dirty guest field focused and unsaved.
  await message.fill("Alternate message");
  const focused = message.and(page.locator(":focus"));
  await branches.click();
  assert.ok(await pane.isVisible());
  await branches.click();
  assert.ok(await pane.isHidden());
  assert.ok(await focused.isVisible());
  await branches.click();
  const overview = button(page, "All branches");
  const allSteps = button(page, "All steps");
  // Taking an unfinished form into comparison carries the actual
  // field. Switching back also leaves the edit uncommitted.
  const pendingField = await message.elementHandle();
  await showTiles(page);
  const carried = repl(page, "Fork 1").getByRole("textbox", {
    name: "Message",
  });
  assert.ok(await carried.evaluate((f, original) => f === original, pendingField));
  assert.equal(await carried.inputValue(), "Alternate message");
  await replStep(page, "Fork 1", 4, 5);
  await focusRepl(page, "Fork 1");
  await saved(page, 1, 4, 5);
  await replBox(page, "Main").uncheck();
  await saved(page, 1, 4, 5);
  await message.focus();
  await button(page, /^Inspect Main\./).click();
  assert.ok(await button(page, /^Restore Main, checkpoint 02\./).isVisible());
  assert.ok(await focused.isVisible());
  await button(page, /^Inspect Main\./).click();
  assert.ok(await focused.isVisible());

  // This branch renders the form at the blank checkpoint. Its own sequence,
  // including every click and edit, is visible on first inspection.
  await button(page, /^Inspect Fork 1\./).click();
  assert.equal(await button(pane, /^Restore Fork 1,/).count(), 5);
  assert.ok(await focused.isVisible());
  await button(page, /^Inspect Fork 1\./).click();
  await allSteps.click();
  const run = button(page, /steps on Fork 1, checkpoints/);
  await run.click();
  assert.equal(await run.getAttribute("aria-expanded"), "true");
  await overview.click();
  await button(page, /^Inspect Fork 1\./).click();
  assert.ok(await focused.isVisible());
  assert.equal(await message.inputValue(), "Alternate message");
  await saved(page, 1, 4, 5);

  // A map jump saves the edit on its own fork before restoring the
  // requested path. The detail view stays on that path too.
  const destination = button(pane, /^Restore Fork 1, checkpoint 04\./);
  await destination.click();
  await saved(page, 1, 4, 5);
  assert.equal(await message.inputValue(), text);
  assert.equal(await destination.getAttribute("aria-current"), "step");
  assert.ok(await destination.and(page.locator(":focus")).isVisible());
  await button(page, /^Inspect Fork 1\./).click();
  // Identical field labels leave the new value as the first difference.
  // The readout associates each edit with its own saved future.
  await button(page, /^Inspect Fork 2\./).hover();
  const readout = pane.getByRole("region", { name: "Branch comparison" });
  await readout.getByRole("heading", { name: "05 First different input" })
    .waitFor();
  const edits = [
    ["Fork 1", "Different message"],
    ["Fork 2", "Alternate message"],
  ];
  for (const [name, value] of edits) {
    const edit = await readout.getByRole("group", { name }).innerText();
    assert.ok(edit.includes("Changed “Message”"), edit);
    assert.ok(edit.includes(value), name + ": " + edit);
  }
  await saved(page, 1, 4, 5);
  assert.equal(await message.inputValue(), text);

  // Each fork has its own edit and the same earlier receipt.
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const guest = name =>
    repl(page, name).getByRole("region", { name: name + " window" });
  const field = name => guest(name).getByRole("textbox", { name: "Message" });
  await showTiles(page);
  await replStep(page, "Fork 1", 4, 5);
  await differenceJump(page, 5).click();
  const toInput = ([name, value]) => [name, JSON.stringify(value) + " ·"];
  await showsDifferences(page, ...edits.map(toInput));
  for (const [name, value] of edits) {
    await replStep(page, name, 5);
    assert.equal(await field(name).inputValue(), value);
    assert.equal(await receipt(guest(name)), text);
  }

  // A pointer seek moves just Fork 2. The group jump puts it back.
  const rail = gallery.getByRole("slider", { name: "Checkpoint for Fork 2" });
  await rail.click({ position: { x: 2, y: 5 } });
  await replStep(page, "Fork 2", 1);
  assert.ok(await field("Fork 2").isHidden());
  await replStep(page, "Fork 1", 5);
  await differenceJump(page, 5).click();
  await replStep(page, "Fork 2", 5);

  // Crossing between panels leaves each unfinished edit local.
  for (const [name] of edits) await field(name).fill(name + " draft");
  // Leave Fork 2's guest tab while its textarea is still focused.
  const right = repl(page, "Fork 2");
  await right.getByRole("tab", { name: "Console" }).click();
  assert.ok(await field("Fork 2").isHidden());
  assert.ok(await field("Fork 1").isVisible());
  await right.getByRole("tab", { name: "UI" }).click();
  await replBox(page, "Fork 2").uncheck();
  await replBox(page, "Fork 2").check();
  await focusRepl(page, "Fork 2");
  await saved(page, 2, 5);
  assert.equal(await message.inputValue(), "Fork 2 draft");
  await showTiles(page);
  for (const [name] of edits) {
    await replStep(page, name, 5, 5);
    assert.equal(await field(name).inputValue(), name + " draft");
  }

  // This draft has only been seen by the host. After refocusing
  // and undoing it, blur must leave the guest at the same step.
  await field("Fork 2").fill("Alternate message");
  await field("Fork 1").click();
  await saved(page, 1, 5);
  await replStep(page, "Fork 2", 5, 5);
  await field("Fork 2").fill("Fork 2 draft");

  // Sending from one pane leaves the other's edit and receipt intact.
  await field("Fork 1").click();
  await button(guest("Fork 1"), "Send").click();
  await replStep(page, "Fork 1", 7, 7);
  assert.equal(await receipt(guest("Fork 1")), "Fork 1 draft");
  assert.equal(await receipt(guest("Fork 2")), text);
  await replStep(page, "Fork 2", 5, 5);
  for (const [name] of edits)
    assert.equal(await field(name).inputValue(), name + " draft");
  // A history destination already on screen seeks just that pane.
  await allSteps.click();
  await button(page, /^Restore Fork 1, checkpoint 04\./).click();
  await replStep(page, "Fork 1", 4, 7);
  assert.equal(await field("Fork 1").inputValue(), text);
  await replStep(page, "Fork 2", 5, 5);
  assert.equal(await field("Fork 2").inputValue(), "Fork 2 draft");

  // Keep two tiles visible while hiding the one with the unfinished
  // message. Its step link brings that pane back without leaving Tiles.
  await overview.click();
  await replBox(page, "Main").check();
  await replBox(page, "Fork 2").uncheck();
  await allSteps.click();
  await button(page, /^Restore Fork 2, checkpoint 05\./).click();
  await replStep(page, "Fork 2", 5);
  assert.equal(await field("Fork 2").inputValue(), "Fork 2 draft");
  await replStep(page, "Fork 1", 4, 7);
  await focusRepl(page, "Fork 2");
  await saved(page, 2, 5);
  assert.equal(await message.inputValue(), "Fork 2 draft");

  // Saving the edit folds the former tip into 06–07. Returning there
  // keeps focus on that checkpoint so arrow navigation still works.
  for (const step of [6, 7]) {
    await message.fill(`Draft ${step}`);
    await message.blur();
    await saved(page, 2, step);
  }
  const tip = button(page, /^Restore Fork 2, checkpoint 07\./);
  await message.fill("One more edit");
  await tip.click();
  await saved(page, 2, 7, 8);
  assert.ok(await tip.and(page.locator(":focus")).isVisible());
  assert.equal(await message.inputValue(), "Draft 7");
  assert.ok(await button(page, /Show 2 steps on Fork 2, checkpoints 06–07/).isVisible());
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
  const counter = `
    var count = 0;
    <div>
      <button onClick={() => {count++; while (true) {}}}>Spin</button>
      <button onClick={() => count++}>Normal</button>
    </div>
  `;
  await submit(page, counter);
  await saved(page, 0, 3);

  await button(page, "Normal").click();
  await saved(page, 0, 4);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 3, 4);

  // JSX loaded during a guest callback survives both Stop and a commit.
  await button(page, "Spin").dblclick();
  await button(page, "Edit JSX").click();
  const editor = page.locator("#input");
  assert.equal(await editor.inputValue(), counter);
  await button(page, /Stop$/).click();
  await page.getByText("Stopped at step 03", { exact: true }).waitFor();
  await saved(page, 0, 3, 4);
  await variable(page, "count", "0");
  await button(page, "Normal").click();
  await saved(page, 1, 4);
  await variable(page, "count", "1");
  assert.equal(await editor.inputValue(), counter);

  // Reset can replace a running VM after confirmation.
  await button(page, "Spin").click();
  await button(page, "Reset").click();
  await button(page.getByRole("dialog"), "Delete and reset").click();
  await saved(page, 0, 3);
  await button(page, "Climb +10").click();
  await saved(page, 0, 4);
  await variable(page, "altitude", "10");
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
