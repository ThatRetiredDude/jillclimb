import assert from "node:assert/strict";
import {
  button,
  differenceJump,
  fixedViewport,
  focusRepl,
  fullyVisible,
  localDifference,
  reachable,
  repl,
  replBox,
  replStep,
  showTiles,
  saved,
  setMapOpen,
  showsDifferences,
  submit,
  variable,
} from "./browser_steps.mjs";

const steps = (page, path) =>
  page.getByRole("region", { name: path + " steps", exact: true });
const report = parent =>
  parent.getByRole("region", { name: "Branch comparison" });

export async function timeline(page) {
  const desktop = page.viewportSize();
  const stage = page.locator("#stage");
  const inspector = page.locator("#inspector");
  const editor = page.locator("#input");
  const pane = page.getByRole("navigation", { name: "Branches" });
  const inspect = path => button(pane, new RegExp("^Inspect " + path + "\\b"));
  const clock = page.getByRole("slider", { name: "Branch checkpoint" });
  const panes = () =>
    Promise.all([
      stage.boundingBox(),
      inspector.boundingBox(),
      editor.boundingBox(),
    ]);
  async function openBranches() {
    await page.locator("#branch-toggle").click();
    const current = page.locator('[aria-current="true"]');
    const live = button(pane, /^Inspect /).and(current);
    assert.ok(await live.and(page.locator(":focus")).isVisible());
  }
  async function altitude(value) {
    assert.equal(await stage.locator("h3").innerText(), `Altitude · ${value}%`);
    await variable(page, "altitude", String(value));
  }

  // Both splitters persist independently of the VM. Double-click restores
  // the responsive layout rather than pinning the current dimensions.
  const height = page.getByRole("separator", { name: "Window height" });
  const width = page.getByRole("separator", { name: "Variables width" });
  const original = await panes();
  await height.press("ArrowUp");
  const handle = await width.boundingBox();
  await width.hover();
  await page.mouse.down();
  await page.mouse.move(handle.x - 90, handle.y + handle.height / 2);
  await page.mouse.up();
  const resized = await panes();
  assert.ok(resized[0].height < original[0].height);
  assert.ok(resized[1].width > original[1].width);
  await page.reload();
  await saved(page, 0, 2);
  assert.deepEqual(await panes(), resized);
  await width.dblclick();
  await height.dblclick();
  assert.deepEqual(await panes(), original);

  // The rendered heading and the guest global must move together.
  await altitude(40);
  const caption = page.locator("#checkpoint-caption");
  assert.equal(await caption.innerText(), "Open Climb");
  await button(page, "Climb +10").click();
  await saved(page, 0, 3);
  await altitude(50);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 2, 3);
  await altitude(40);

  // After reload, the warning still names the step a new input would fork.
  await page.reload();
  await saved(page, 0, 2, 3);
  assert.equal(await caption.innerText(), "Next input forks from Main · 02.");
  await button(page, "Next checkpoint").click();
  await saved(page, 0, 3);
  await altitude(50);

  // Siblings with identical actions are still distinct branches.
  for (let fork = 1; fork <= 7; fork++) {
    await button(page, "Previous checkpoint").click();
    await saved(page, fork - 1, 2, 3);
    await button(page, "Descend −10").click();
    await saved(page, fork, 3);
  }
  await altitude(30);
  await openBranches();

  // Main is the only tip ending in a climb. Its state change still
  // fits in full beside the seven descents.
  const gain = inspect("Main").getByText("altitude 40 → 50");
  await fullyVisible(gain, "Main's result");
  assert.ok(await gain.evaluate(el => el.scrollWidth <= el.clientWidth));

  // Tab visits the focused branch's checkbox. The live scrubber
  // belongs to the REPL, between Previous and Next.
  await page.keyboard.press("Tab");
  const pick = replBox(page, "Fork 7");
  assert.ok(await pick.and(page.locator(":focus")).isVisible());
  // The last pick stays in the keyboard column. Space can't uncheck it.
  assert.ok(await pick.isDisabled());
  await page.keyboard.press("Space");
  assert.ok(await pick.isChecked());
  await page.keyboard.press("Tab");
  assert.ok(!(await pane.locator(":focus").count()));
  await button(page, "Previous checkpoint").press("Tab");
  assert.ok(await clock.and(page.locator(":focus")).isVisible());

  // Of the paths leaving 02, the closest siblings match all the way
  // to their tips. The lowest fork ID breaks the tie.
  await inspect("Fork 7").hover();
  const comparison = report(pane);
  await comparison.getByRole("heading", { name: "03 Inputs match through here" })
    .waitFor();
  for (const name of ["Fork 1", "Fork 7"])
    assert.ok(await comparison.getByRole("group", { name }).isVisible());

  // With no room below this tree, the card floats beside the pane
  // without covering any of its rows. Escape dismisses just the card.
  await page.setViewportSize({ width: desktop.width, height: 360 });
  await inspect("Main").hover();
  await comparison.getByRole("heading", { name: "03 First different input" })
    .waitFor();
  await fullyVisible(comparison, "floating comparison");
  const edge = await pane.boundingBox();
  assert.ok((await comparison.boundingBox()).x >= edge.x + edge.width);
  await page.keyboard.press("Escape");
  assert.ok(await comparison.isHidden());
  assert.ok(await inspect("Main").isVisible());
  await saved(page, 7, 3);
  await page.setViewportSize(desktop);

  // When just one path grows, there is still no differing input pair.
  await submit(page, "\n// Leave a marker\nvar marker = 7");
  await saved(page, 7, 4);
  await inspect("Fork 7").hover();
  await comparison.getByRole("heading", { name: "04 Only Fork 7 continues" })
    .waitFor();
  assert.ok(await pane.isVisible());
  assert.equal(await button(pane, /^Inspect /).count(), 8);
  const siblings = button(pane, /From Main, checkpoint 02, Open Climb/);
  assert.equal(await siblings.count(), 7);
  assert.equal(await button(pane, /^Restore /).count(), 0);

  // Navigating the overview and reading another branch leave the live
  // window, saved cursor and unfinished expression in place.
  const draft = "altitude + ";
  await editor.fill(draft);
  await inspect("Fork 7").press("Home");
  assert.ok(await inspect("Main").and(page.locator(":focus")).isVisible());
  await page.keyboard.press("ArrowRight");
  const mainTip = button(pane, /^Restore Main, checkpoint 03\./);
  const mainRows = button(steps(page, "Main"), /^Restore Main,/);
  assert.ok(await mainRows.and(page.locator(":focus")).isVisible());
  await mainTip.waitFor();
  assert.equal(await button(pane, /^Restore Main,/).count(), 3);
  assert.equal(await button(pane, /^Restore Fork/).count(), 0);
  assert.equal(await pane.locator('[aria-current="step"]:visible').count(), 0);
  await saved(page, 7, 4);
  await altitude(30);
  assert.equal(await editor.inputValue(), draft);

  // The slider still follows Fork 7 while inspecting Main's steps.
  await clock.press("ArrowLeft");
  await saved(page, 7, 3, 4);
  await altitude(30);
  assert.ok(await mainTip.isVisible());
  await page.keyboard.press("ArrowRight");
  await saved(page, 7, 4);
  await mainTip.press("Escape");
  assert.ok(await inspect("Main").and(page.locator(":focus")).isVisible());

  // A leading comment names the checkpoint and leaves the source intact.
  await inspect("Fork 7").click();
  const marked = button(pane, /^Restore Fork 7, checkpoint 04\./);
  assert.ok(await marked.getByText("Leave a marker", { exact: true }).isVisible());
  assert.match(await page.locator("#log").innerText(), /\/\/ Leave a marker/);

  // Drag back to the shared prefix. The preview precedes mouseup, but
  // releasing outside the slider still saves this fork's choice of future.
  const rail = await clock.boundingBox();
  const bounds = await pane.boundingBox();
  assert.ok((await stage.boundingBox()).x >= bounds.x + bounds.width);
  await page.mouse.move(rail.x + rail.width - 2, rail.y + rail.height / 2);
  await page.mouse.down();
  await page.mouse.move(rail.x + rail.width / 3, rail.y + rail.height + 30);
  await altitude(40);
  await page.mouse.up();
  await saved(page, 7, 2, 4);
  await page.reload();
  await saved(page, 7, 2, 4);
  await altitude(40);
  await openBranches();
  await inspect("Fork 7").click();
  await clock.press("ArrowRight");
  await saved(page, 7, 3, 4);
  await altitude(30);
  await page.keyboard.press("ArrowRight");
  await saved(page, 7, 4);
  await variable(page, "marker", "7");

  // Choosing a shared ancestor in the map preserves this fork's future.
  await button(pane, /^Restore Fork 7, checkpoint 02\./).click();
  await saved(page, 7, 2, 4);
  await marked.click();
  await saved(page, 7, 4);
  await inspect("Fork 7").click();
  await page.keyboard.press("Escape");
  await pane.waitFor({ state: "hidden" });
  assert.ok(await page.locator("#branch-toggle:focus").isVisible());

  // Narrow screens swap panes without losing access to earlier branches.
  await page.setViewportSize({ width: 360, height: 740 });
  await button(page, "Variables").click();
  assert.ok(await width.isHidden());
  assert.ok(await editor.isHidden());
  await openBranches();
  const mobile = await pane.boundingBox();
  assert.ok(mobile.x >= 0 && mobile.x + mobile.width <= 360);
  // The phone drawer leaves the workspace strip reachable and the
  // guest mounted. On a wider screen the same map docks beside it.
  const strip = page.getByRole("navigation", { name: "Show REPL" });
  await reachable(button(strip, "Main"), "Main above the drawer");
  const stripBox = await strip.boundingBox();
  assert.ok(mobile.y >= stripBox.y + stripBox.height);
  await page.setViewportSize(desktop);
  await stage.waitFor();
  const dock = await pane.boundingBox();
  assert.ok((await stage.boundingBox()).x >= dock.x + dock.width);
  await page.setViewportSize({ width: 360, height: 740 });
  await inspect("Main").click();
  await saved(page, 7, 4);
  await button(pane, /^Restore Main, checkpoint 03\./).click();
  await saved(page, 0, 3);
  assert.ok(await pane.isHidden());
  const preview = button(page, "Preview for Main");
  await preview.click();
  assert.ok(await stage.isHidden());
  await preview.click();
  await altitude(50);

  // A phone shows the previous value without requiring hover.
  const altitudeRow = inspector.locator(".binding").filter({
    has: page.getByText("altitude", { exact: true }),
  });
  assert.ok(await altitudeRow.getByText("40", { exact: true }).isVisible());

  // Edit JSX reveals and focuses the editor even when viewing Variables.
  await button(page, "Edit JSX").click();
  assert.ok(await editor.isVisible());
  assert.ok(await page.locator("#input:focus").isVisible());
  assert.equal(
    await editor.inputValue(),
    await page.locator("#log code").nth(1).textContent(),
  );
  assert.ok(await button(page, "Edit JSX").isDisabled());

  // Both help dialogs are reachable from the console on a phone.
  const toolbar = page.locator(".console-bar");
  const api = button(toolbar, "Window API");
  const shortcuts = button(toolbar, "Shortcuts");
  await fullyVisible(api.or(shortcuts), "console help");
  await api.click();
  assert.ok(await page.getByRole("dialog", { name: "Window API" }).isVisible());
  await page.keyboard.press("Escape");
  assert.ok(await api.and(page.locator(":focus")).isVisible());
  await shortcuts.click();
  const keys = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  assert.ok(await keys.isVisible());
  await page.keyboard.press("Escape");
  await button(page, "Variables").click();
  await button(page, "Console").click();
  assert.ok(await editor.isVisible());
  assert.ok(await inspector.isHidden());
  await page.setViewportSize(desktop);
}

// Main descends at 05, Fork 1 climbs there. They split three steps
// earlier and end at the same altitude. Inspect with the REPL rewound.
async function equalAltitude(page) {
  const log = page.getByRole("region", { name: "Console history" });
  const climb = "Climb +10";
  const descend = "Descend −10";
  const paths = [
    [climb, climb, descend, climb],
    [climb, climb, climb, descend],
  ];
  // Keep the rendered route and marker at each step so we can later
  // compare each REPL with what the guest window actually displayed.
  const svg = page.locator("#stage").getByRole("img", { name: /^Ascent:/ });
  const trails = [];
  for (const [branch, path] of paths.entries()) {
    if (branch) {
      // Reading the code doesn't seek. Only its step number does.
      await log.locator("article").first().locator("code").click();
      await saved(page, 0, 7);
      await button(log, "02").click();
      await saved(page, 0, 2, 7);
    }
    trails[branch] = { 2: await svg.innerHTML() };
    for (const [i, name] of path.entries()) {
      await button(page, name).click();
      await saved(page, branch, i + 3);
      trails[branch][i + 3] = await svg.innerHTML();
    }
    await submit(page, "altitude");
    await saved(page, branch, 7);
    trails[branch][7] = await svg.innerHTML();
  }

  await button(log, "03").click();
  await saved(page, 1, 3, 7);
  await button(page, "Branches").click();
  return { climb, descend, trails };
}

export async function firstDifference(page) {
  const { climb, descend } = await equalAltitude(page);
  const pane = page.getByRole("navigation", { name: "Branches" });
  const editor = page.getByRole("textbox", { name: "JavaScript input" });
  const main = button(pane, /^Inspect Main\./);
  const fork = button(pane, /^Inspect Fork 1\..*From Main, checkpoint 02,/);
  for (const tip of [main, fork]) {
    assert.ok(await tip.getByText("altitude", { exact: true }).isVisible());
    assert.ok(await tip.getByText("60", { exact: true }).isVisible());
  }
  const draft = "100 - ";
  await editor.fill(draft);
  async function stillRewound() {
    assert.equal(await editor.inputValue(), draft);
    const altitude = page.getByRole("heading", { name: "Altitude · 50%" });
    assert.ok(await altitude.isVisible());
    await saved(page, 1, 3, 7);
  }

  const readout = report(pane);
  async function comparison(readout) {
    await readout.getByRole("heading", { name: "05 First different input" })
      .waitFor();
    const text = (await readout.innerText()).replace(/\s+/g, " ");
    assert.match(text, /02 Forked from Main Open Climb altitude = 40 03–04/);
    assert.ok(await readout.getByText("03–04 Matching inputs").isVisible());
    for (const [path, action, to] of [
      ["Main", descend, 50],
      ["Fork 1", climb, 70],
    ]) {
      const side = readout.getByRole("group", { name: path, exact: true });
      assert.ok(await side.getByText(action).isVisible());
      assert.ok(await side.getByText("altitude 60 → " + to).isVisible());
    }
  }

  const row = await main.boundingBox();
  const point = [row.x + row.width / 2, row.y + row.height / 2];
  await page.mouse.move(...point);
  await comparison(readout);
  await stillRewound();

  // The readout leaves the branch under the pointer. Clicking there
  // still opens that lineage, where we can verify the annotated step.
  await page.mouse.click(...point);
  const choice = button(pane, /^Restore Main, checkpoint 05\./);
  assert.ok(await choice.getByText(descend).isVisible());
  assert.ok(await choice.getByText("altitude 60 → 50").isVisible());
  const path = steps(page, "Main");
  await button(path, "Differences from Fork 1").click();
  await comparison(report(path));
  await stillRewound();

  // With the pointer outside the diagram, reach the other branch
  // by keyboard alone and read the same pair.
  await page.keyboard.press("Escape");
  assert.ok(await path.isHidden());
  assert.ok(await main.and(page.locator(":focus")).isVisible());
  await page.keyboard.press("ArrowDown");
  assert.ok(await fork.and(page.locator(":focus")).isVisible());
  await comparison(readout);
  await stillRewound();

  // This pair fits below the two-row tree. With no floating card
  // to dismiss, Escape returns to the workspace in one keystroke.
  assert.ok((await readout.boundingBox()).y >= (await fork.boundingBox()).y);
  await page.keyboard.press("Escape");
  assert.ok(await pane.isHidden());
  assert.ok(await page.locator("#branch-toggle:focus").isVisible());
  await stillRewound();
}

const checkpointSlider = gallery => path =>
  gallery.getByRole("slider", { name: "Checkpoint for " + path });

export async function branchWindows(page) {
  const { trails, climb, descend } = await equalAltitude(page);
  const pane = page.getByRole("navigation", { name: "Branches" });
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const box = name => replBox(page, name);
  const names = ["Main", "Fork 1"];
  const cards = names.map(name => gallery.getByRole("figure", { name }));
  const [main, fork] = cards;
  const together = gallery.getByRole("checkbox", { name: "Link sliders" });
  const scrub = checkpointSlider(gallery);
  const draft = "altitude / ";
  await page.locator("#input").fill(draft);
  async function windows(...steps) {
    for (const [i, step] of steps.entries()) {
      const name = names[i] + ", step 0" + step;
      await replStep(page, names[i], step);
      const guest = cards[i].getByRole("region", { name: names[i] + " window" });
      const svg = guest.getByRole("img", { name: /^Ascent:/ });
      await svg.waitFor();
      assert.ok(await svg.innerHTML() === trails[i][step], name + " route");
    }
    assert.equal(await gallery.getByRole("figure").count(), steps.length);
    assert.equal(await fork.locator("textarea").inputValue(), draft);
  }

  // The pane follows the historical fork. Adding Main shows both
  // clocks where we left them, even though neither is at the tip.
  assert.ok(await box("Fork 1").isChecked());
  assert.ok(await button(page, /^Tiles · /).isHidden());
  await box("Main").check();
  await windows(2, 3);
  await button(main, "Latest step on Main").click();
  await windows(7, 3);
  await scrub("Main").press("ArrowLeft");
  await windows(6, 3);
  assert.ok(!(await together.isChecked()));
  await differenceJump(page, 5).click();
  await windows(5, 5);
  const split = [
    ["Main", descend, "altitude 60 → 50"],
    ["Fork 1", climb, "altitude 60 → 70"],
  ];
  await showsDifferences(page, ...split);
  assert.ok(trails[0][5] !== trails[1][5]);
  assert.ok(trails[0][7] === trails[1][7]);
  for (const [card, action] of [[main, descend], [fork, climb]]) {
    await card.getByRole("tab", { name: "Console" }).click();
    const step = card.getByRole("log").locator("article").last();
    assert.equal(await step.locator("summary").innerText(), action);
    await card.getByRole("tab", { name: "UI" }).click();
  }

  // Either range can move both REPLs. Unlinking leaves the other
  // one in place as we compare steps at different depths.
  await together.check();
  await scrub("Main").press("ArrowLeft");
  await windows(4, 4);
  const climbs = names.map(path => [path, climb, "altitude 50 → 60"]);
  await showsDifferences(page, ...climbs);
  await scrub("Fork 1").press("ArrowLeft");
  await windows(3, 3);
  await together.uncheck();
  await scrub("Main").press("End");
  await windows(7, 3);
  await showsDifferences(
    page,
    ["Main", "altitude", "60"],
    ["Fork 1", climb, "altitude 40 → 50"],
  );
  await scrub("Fork 1").press("ArrowLeft");
  await windows(7, 2);

  // Move from the tile back to the full editor at the same point.
  await focusRepl(page, "Fork 1");
  await saved(page, 1, 2, 7);
  assert.ok(await gallery.isHidden());
  assert.equal(await page.locator("#input").inputValue(), draft);
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 3, 7);
  await showTiles(page);
  await windows(7, 3);
  await scrub("Fork 1").press("ArrowLeft");
  await windows(7, 2);

  // Hiding the navigator leaves both REPLs available.
  await button(page, "Branches").click();
  assert.ok(await pane.isHidden());
  await windows(7, 2);
  await button(page, "Branches").click();
  async function routeVisible(card) {
    const name = await card.getAttribute("aria-label");
    const guest = card.getByRole("region", { name: name + " window" });
    await fixedViewport(guest);
    await fullyVisible(guest.getByRole("img", { name: /^Ascent:/ }), name);
    await reachable(guest.getByRole("button"), name + " climb controls");
  }
  for (const card of cards) await routeVisible(card);
  await windows(7, 2);

  // Dismissing the phone drawer leaves both REPLs in place.
  await page.setViewportSize({ width: 320, height: 568 });
  await button(page, "Branches").click();
  assert.ok(await pane.isHidden());
  await main.scrollIntoViewIfNeeded();
  await routeVisible(main);
  const center = el => el.scrollIntoView({ block: "center" });
  await fork.evaluate(center);
  await routeVisible(fork);
  await windows(7, 2);

  // Expand to give this guest more height at the full phone width.
  const a = await main.boundingBox();
  const b = await fork.boundingBox();
  const left = Math.min(a.x, b.x);
  const right = Math.max(a.x + a.width, b.x + b.width);
  assert.ok(left >= 0 && right <= page.viewportSize().width);
  const guest = fork.getByRole("region", { name: "Fork 1 window" });
  const small = await guest.boundingBox();
  await button(fork, "Enlarge tile for Fork 1").click();
  const wide = await fork.boundingBox();
  assert.ok(Math.abs(wide.width - (right - left)) < 1);
  assert.ok((await guest.boundingBox()).height > small.height);
  await guest.evaluate(center);
  await routeVisible(fork);
  await button(fork, "Restore tile size for Fork 1").click();
  await fork.evaluate(center);
  assert.ok(Math.abs((await guest.boundingBox()).height - small.height) < 1);
  await routeVisible(fork);
  await windows(7, 2);
  await together.check();
  await scrub("Main").press("Home");
  for (const name of names) {
    await replStep(page, name, 1);
    const guest = gallery.getByRole("region", { name: name + " window" });
    await guest.getByRole("img", { name: /^Ascent:/ }).waitFor({
      state: "hidden",
    });
  }
  await button(gallery, "All latest").click();
  await windows(7, 7);
  for (const path of names)
    assert.ok(await localDifference(page, path).isHidden());

  // Click where the jump actually sits after arriving from the
  // map. Avoid a locator click's automatic scroll into view.
  await button(page, "Branches").click();
  await showTiles(page);
  assert.ok(await pane.isHidden());
  const jump = differenceJump(page, 5);
  await fullyVisible(jump, "mobile difference jump");
  const bar = gallery.locator(".saved-bar");
  const before = (await bar.boundingBox()).y;
  const top = (await page.getByRole("main").boundingBox()).y;
  assert.ok(Math.abs(before - top) < 2, "group controls stay at top of workspace");
  const { x, y, width, height } = await jump.boundingBox();
  await page.mouse.click(x + width / 2, y + height / 2);
  await windows(5, 5);
  await showsDifferences(page, ...split);
  await (await gallery.elementHandle()).waitForElementState("stable");
  const after = (await bar.boundingBox()).y;
  assert.ok(Math.abs(before - after) < 2, "toolbar moved to " + after);
  await button(page, "Branches").click();
  await button(pane, "Main only").click();
  assert.ok(await gallery.isHidden());
  await saved(page, 0, 5, 7);
}

export async function compareSameResult(page) {
  // Same first line, same result, no comments. Each UI pane exposes
  // its own differing argument without needing to open either console.
  const maximum = n => "Math.max(altitude,\n  " + n + ")";
  await submit(page, maximum(10));
  await saved(page, 0, 3);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 2, 3);
  await submit(page, maximum(20));
  await saved(page, 1, 3);

  await button(page, "Branches").click();
  await replBox(page, "Main").check();
  assert.ok(await replBox(page, "Fork 1").isChecked());
  const jump = differenceJump(page, 3);
  assert.equal(await jump.getAttribute("aria-pressed"), "false");
  await jump.click();
  await showsDifferences(page, ["Main", "10", "40"], ["Fork 1", "20", "40"]);
  assert.equal(await jump.getAttribute("aria-pressed"), "true");
  await button(page, "All latest").click();
  assert.equal(await jump.getAttribute("aria-pressed"), "false");
}

export async function compareLineages(page) {
  const log = page.locator("#log");
  const pane = page.getByRole("navigation", { name: "Branches" });
  const draft = "altitude * ";
  const up = "Climb +10";
  const down = "Descend −10";
  async function walk(branch, start, ...moves) {
    for (const [i, move] of moves.entries()) {
      await button(page.locator("#stage"), move).click();
      await saved(page, branch, start + i + 1);
    }
  }
  async function seek(branch, depth, total) {
    await button(log, String(depth).padStart(2, "0")).click();
    await saved(page, branch, depth, total);
  }

  // Fork 2 inherits its first two climbs from Fork 1. Fork 3 repeats
  // them on its own path, then descends where Fork 2 climbed again.
  await walk(0, 2, down);
  await seek(0, 2, 3);
  await walk(1, 2, up, up, down);
  await seek(1, 4, 5);
  await walk(2, 4, up);
  await seek(2, 2, 5);
  await walk(3, 2, up, up, down);

  // Rewind well before either choice. Comparisons still read the tips.
  await seek(3, 2, 5);
  await page.locator("#input").fill(draft);
  const prompt = path => repl(page, path).locator("textarea");
  await button(page, "Branches").click();
  const box = path => replBox(page, path);
  const mainOnly = button(pane, "Main only");
  const readout = report(pane);
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const slider = checkpointSlider(gallery);
  const main = button(pane, /^Inspect Main\./);

  // Pick two branches born at different checkpoints, skipping the
  // branch between them. From the last pick we can still arrow
  // through the column and add a branch with Space.
  await box("Fork 2").check();
  await box("Fork 3").uncheck();
  assert.ok(await box("Fork 2").isDisabled());
  await box("Fork 2").press("ArrowUp");
  assert.ok(await box("Fork 1").and(page.locator(":focus")).isVisible());
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Space");
  assert.ok(await box("Fork 3").isChecked());
  assert.ok(await box("Fork 2").isEnabled());
  assert.ok(!(await box("Fork 1").isChecked()));
  await pane.getByRole("heading", { name: "Branches" }).hover();
  await readout.waitFor({ state: "hidden" });
  assert.ok(await mainOnly.isVisible());

  // Hovering an unselected path keeps both picks and leaves the
  // current checkpoint alone. Only the toolbar jump moves the panes.
  await main.hover();
  const auto = readout.getByRole("heading", { name: "03 First different input" });
  await auto.waitFor();
  await replStep(page, "Fork 3", 2, 5);
  assert.equal(await prompt("Fork 3").inputValue(), draft);

  const pair = [
    ["Fork 2", up, "altitude 60 → 70"],
    ["Fork 3", down, "altitude 60 → 50"],
  ];
  await differenceJump(page, 5).click();
  for (const [path] of pair) await replStep(page, path, 5);
  await showsDifferences(page, ...pair);

  // Main moves the first difference back two steps, before Fork 2
  // had its own checkpoints. Both forks took the same first climb.
  await box("Main").check();
  await replStep(page, "Fork 2", 5);
  await differenceJump(page, 3).click();
  for (const path of ["Main", "Fork 2", "Fork 3"])
    await replStep(page, path, 3);
  await showsDifferences(
    page,
    ["Main", down, "altitude 40 → 30"],
    ["Fork 2", up, "via Fork 1", "altitude 40 → 50"],
    ["Fork 3", up, "altitude 40 → 50"],
  );
  assert.match(
    await slider("Fork 2").getAttribute("aria-valuetext"),
    /Climb \+10 · via Fork 1/,
  );
  // The full report is still available from inside a checked branch.
  const endpoint = button(pane, /^Inspect Fork 3\./);
  await endpoint.click();
  const path = steps(page, "Fork 3");
  const details = report(path);
  assert.ok(await details.isHidden());
  await button(path, "Differences across open REPLs").click();
  await details.getByRole("heading", {
    name: "First different input at step 03",
  }).waitFor();
  const both = details.getByRole("group", { name: "Fork 2, Fork 3" });
  assert.ok(await both.getByText("altitude 40 → 50").isVisible());
  await railsMeetRows(pane);

  await button(gallery, "All latest").click();
  await replStep(page, "Main", 3);
  for (const [path] of pair) await replStep(page, path, 5);
  await differenceJump(page, 3).click();
  await box("Main").uncheck();
  await replStep(page, "Fork 3", 3, 5);
  await details.getByRole("heading", {
    name: "First different input at step 05",
  }).waitFor();

  // Keep the selection while opening steps and closing the pane.
  await main.click();
  assert.ok(await button(pane, /^Restore Main, checkpoint 03\./).isVisible());
  const mainPath = steps(page, "Main");
  await button(mainPath, "Differences from Fork 1").click();
  await report(mainPath).getByRole("heading", {
    name: "03 First different input",
  }).waitFor();
  await main.click();
  await button(page, "Branches").click();
  await differenceJump(page, 5).click();
  await showsDifferences(page, ...pair);
  await button(page, "Branches").click();
  assert.ok(await box("Fork 2").isChecked());
  assert.ok(await box("Fork 3").isChecked());

  // The remaining paths agree to both tips.
  await box("Fork 1").check();
  await box("Fork 2").uncheck();
  await button(gallery, "All latest").click();
  await replStep(page, "Fork 3", 5, 5);

  // Appending enables the jump. Even where the toolbar can wrap,
  // making the jump available must not shift the panes.
  const desktop = page.viewportSize();
  await setMapOpen(page, false);
  await page.setViewportSize({ width: 700, height: 500 });
  const footprint = () => gallery.locator(".saved-bar").evaluate(bar => ({
    toolbarHeight: bar.offsetHeight,
    jumpsWidth: bar.querySelector(".window-cursors").offsetWidth,
  }));
  assert.ok(await button(gallery, "Inputs match through 05").isDisabled());
  const dormant = await footprint();
  const guest = repl(page, "Fork 3").getByRole("region", {
    name: "Fork 3 window",
  });
  await button(guest, up).click();
  await replStep(page, "Fork 3", 6);
  assert.deepEqual(await footprint(), dormant);
  for (const path of ["Fork 1", "Fork 3"])
    assert.ok(await localDifference(page, path).isHidden());
  await differenceJump(page, 6, true).click();
  await replStep(page, "Fork 1", 5, 5);
  const end = ["Fork 1", "No step 06"];
  const climb = ["Fork 3", up, "altitude 50 → 60"];
  await showsDifferences(page, end, climb);
  await page.setViewportSize(desktop);

  // On a phone, compare three paths at once. One ends before the
  // other two take different inputs at 06.
  await slider("Fork 3").press("ArrowLeft");
  await replStep(page, "Fork 3", 5, 6);
  await button(guest, down).click();
  await replStep(page, "Fork 4", 6);
  await page.setViewportSize({ width: 320, height: 568 });
  await setMapOpen(page, true);
  assert.ok(await box("Fork 4").isChecked());
  await box("Fork 3").check();
  assert.ok(await pane.isVisible());
  await showTiles(page);
  await differenceJump(page, 6).click();
  await showsDifferences(page, end, climb, ["Fork 4", down, "altitude 50 → 40"]);
  assert.equal(await prompt("Fork 4").inputValue(), draft);

  // Main only works even with Main absent from Tiles. Its checked
  // box takes focus, ready to pick another branch with arrow keys.
  await setMapOpen(page, true);
  await mainOnly.click();
  assert.ok(await pane.isVisible());
  assert.equal(await pane.getByRole("checkbox", { checked: true }).count(), 1);
  assert.ok(await box("Main").isChecked());
  assert.ok(await box("Main").isDisabled());
  assert.ok(await box("Main").and(page.locator(":focus")).isVisible());
  assert.ok(await mainOnly.isHidden());
  await page.setViewportSize(desktop);
  await main.hover();
  await auto.waitFor();
}

// Compare actual SVG ends with the buttons. A split mark can still
// look right while the lines below an expanded history miss their rows.
async function railsMeetRows(pane) {
  const rows = button(pane, /^Inspect /);
  await (await rows.last().elementHandle()).waitForElementState("stable");
  const { ends, centers } = await rows.evaluateAll(buttons => {
    const svg = document.querySelector(".fork-lines svg");
    const right = svg.getBoundingClientRect().right;
    const paths = svg.querySelectorAll("g:not(.route) > path");
    const ends = Array.from(paths, p =>
      p.getPointAtLength(p.getTotalLength()).matrixTransform(p.getScreenCTM())
    ).filter(p => Math.abs(p.x - right) < 1).map(p => p.y);
    const centers = buttons.map(b => {
      const { top, bottom } = b.getBoundingClientRect();
      return (top + bottom) / 2;
    });
    return { ends: ends.sort((a, b) => a - b), centers };
  });
  assert.equal(ends.length, centers.length, "one rail per endpoint");
  centers.forEach((y, i) =>
    assert.ok(Math.abs(ends[i] - y) < 1, `rail at ${ends[i]}px, row at ${y}px`)
  );
}

async function themeMatches(surface, theme) {
  // Include the background behind any transparent containers.
  const { scheme, light } = await surface.evaluate(el => {
    const layers = [];
    for (let e = el; e; e = e.parentElement)
      layers.push(getComputedStyle(e).backgroundColor);
    const pixel = new OffscreenCanvas(1, 1).getContext("2d");
    for (const color of layers.reverse()) {
      pixel.fillStyle = color;
      pixel.fillRect(0, 0, 1, 1);
    }
    const [r, g, b] = pixel.getImageData(0, 0, 1, 1).data;
    return { scheme: getComputedStyle(el).colorScheme, light: r + g + b > 384 };
  });
  assert.equal(scheme, theme);
  assert.equal(light, theme === "light", theme + " sidebar surface");
}

export async function longInlinePath(page) {
  const stage = page.locator("#stage");
  const up = button(stage, "Climb +10");
  const down = button(stage, "Descend −10");
  async function walk(branch, from, to) {
    for (let step = from; step <= to; step++) {
      await (step % 2 ? up : down).click();
      await saved(page, branch, step);
    }
  }
  await walk(0, 3, 5);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 4, 5);
  await down.click();
  await saved(page, 1, 5);
  await walk(1, 6, 15);

  // Count from the fork point at 04. The 12 steps through 15 fit
  // without a middle fold, even with three earlier steps.
  await button(page, "Branches").click();
  const pane = page.getByRole("navigation", { name: "Branches" });
  const endpoint = button(pane, /^Inspect Fork 1\./);
  await endpoint.click();
  const path = steps(page, "Fork 1");
  const rows = button(path, /^Restore /);
  const visible = () => rows.evaluateAll(els =>
    els.map(el => Number(el.ariaLabel.match(/checkpoint (\d+)/)[1]))
  );
  const earlier = button(path, /earlier steps, checkpoints 01–03/);
  assert.equal(await earlier.getAttribute("aria-expanded"), "false");
  assert.deepEqual(await visible(), Array.from({ length: 12 }, (_, i) => 4 + i));

  // The thirteenth step folds the middle in place.
  await up.click();
  await saved(page, 1, 16);
  const middle = button(path, /7 steps on Fork 1, checkpoints 07–13/);
  assert.equal(await middle.getAttribute("aria-expanded"), "false");
  assert.deepEqual(await visible(), [4, 5, 6, 14, 15, 16]);

  // Grow a child below the long branch so we can check that opening
  // its history makes room for the list inside the graph.
  await endpoint.click();
  await button(page, "Previous checkpoint").click();
  await saved(page, 1, 15, 16);
  await down.click();
  await saved(page, 2, 16);
  await endpoint.click();
  await replBox(page, "Main").check();
  await replBox(page, "Fork 1").check();
  await middle.click();
  assert.equal(await earlier.getAttribute("aria-expanded"), "false");
  await button(path, /^Restore Fork 1, checkpoint 09\./).click();
  await replStep(page, "Fork 1", 9, 16);
  await middle.click();
  assert.deepEqual(await visible(), [4, 5, 6, 9, 14, 15, 16]);

  // Scrubbing the pane moves its marker into the collapsed range.
  // Then focus and scrub Main. Fork 1 still shows its own cursor.
  const rail = name => repl(page, name).getByRole("slider");
  await rail("Fork 1").press("ArrowRight");
  await replStep(page, "Fork 1", 10, 16);
  await rail("Main").press("Home");
  await replStep(page, "Main", 1, 5);
  const current = rows.and(page.locator('[aria-current="step"]'));
  assert.match(await current.getAttribute("aria-label"), /checkpoint 10\./);
  assert.deepEqual(await visible(), [4, 5, 6, 10, 14, 15, 16]);

  // Opening both ranges gives a single list in the sidebar's scroll.
  await earlier.click();
  assert.equal(await middle.getAttribute("aria-expanded"), "false");
  await middle.click();
  assert.deepEqual(await visible(), Array.from({ length: 16 }, (_, i) => i + 1));
  const last = rows.last();
  const next = button(pane, /^Inspect Fork 2\./);
  for (const size of [page.viewportSize(), { width: 320, height: 568 }]) {
    await page.setViewportSize(size);
    for (const el of [path, path.locator("#branch-map")])
      assert.ok(await el.evaluate(e => e.scrollHeight <= e.clientHeight));
    await next.scrollIntoViewIfNeeded();
    await fullyVisible(last.or(next), "end of path at " + size.width + "px");
    const { y, height } = await last.boundingBox();
    assert.ok(y + height <= (await next.boundingBox()).y, "next branch follows list");
    await railsMeetRows(pane);
  }
}

export async function foldedTimeline(page) {
  await page.emulateMedia({ colorScheme: "light" });
  const map = page.locator("#branch-map");
  const row = (step, branch = "Fork 2") =>
    button(map, new RegExp(`^Restore ${branch}, checkpoint ${step}\\.`));
  const climb = button(page, "Climb +10");
  const descend = button(page, "Descend −10");
  await submit(page, "// Trailhead\naltitude");
  await saved(page, 0, 3);
  await submit(page, "const meanElevationAcrossAllVisitedCheckpoints =");
  await saved(page, 0, 4);
  for (let step = 5; step <= 28; step++) {
    await (step % 2 ? climb : descend).click();
    await saved(page, 0, step);
  }

  // Fork twice at interior steps while the overview is open.
  await page.locator("#branch-toggle").click();
  const log = page.locator("#log");
  await button(log, "25").click();
  await saved(page, 0, 25, 28);
  await climb.click();
  await saved(page, 1, 26);
  await climb.click();
  await saved(page, 1, 27);
  await button(log, "26").click();
  await saved(page, 1, 26, 27);
  await descend.click();
  await saved(page, 2, 27);

  // Recording nested forks updates the overview in place. A fork at 26
  // on Fork 1 must not appear to descend from 26 on Main.
  const paneNav = page.getByRole("navigation", { name: "Branches" });
  assert.equal(await button(paneNav, /^Inspect /).count(), 3);
  const first = button(paneNav, /^Inspect Fork 1\..*From Main, checkpoint 25,/);
  const second = button(
    paneNav,
    /^Inspect Fork 2\..*From Fork 1, checkpoint 26,/,
  );
  // The author's heading survives the later clicks. Each split is drawn
  // on its parent line, and the nested split reads later from the left.
  const main = button(paneNav, /^Inspect Main\. Trailhead/);
  assert.match(await main.innerText(), /Tip · Descend/);
  async function splitOn(n, branch) {
    const mark = await paneNav.getByText(n, { exact: true }).boundingBox();
    const line = await branch.boundingBox();
    const y = mark.y + mark.height / 2;
    assert.ok(y >= line.y && y <= line.y + line.height);
    return mark.x;
  }
  assert.ok(await splitOn("25", main) < await splitOn("26", first));
  await second.press("ArrowLeft");
  assert.ok(await first.and(page.locator(":focus")).isVisible());
  await page.keyboard.press("Enter");
  assert.ok(await first.and(page.locator(":focus")).isVisible());
  assert.equal(await first.getAttribute("aria-expanded"), "true");
  await saved(page, 2, 27);
  await variable(page, "altitude", "50");

  // Opening Fork 1 starts at its fork point and shows both unique steps.
  // Left crosses into earlier history without restoring or changing paths.
  const firstSteps = [25, 26, 27].map(step => row(step, "Fork 1"));
  assert.equal(await button(map, /^Restore /).count(), firstSteps.length);
  for (const step of firstSteps) assert.ok(await step.isVisible());

  // The expanded steps occupy their own vertical space in the tree.
  await railsMeetRows(paneNav);
  let bottom = -Infinity;
  for (const item of [first, ...firstSteps, second]) {
    const box = await item.boundingBox();
    assert.ok(box.y >= bottom - 1, await item.getAttribute("aria-label"));
    bottom = box.y + box.height;
  }

  // Both the map and its inline list follow theme changes in place.
  for (const theme of ["dark", "light"]) {
    await button(page, "Switch to " + theme + " mode").click();
    await themeMatches(paneNav, theme);
    await themeMatches(steps(page, "Fork 1"), theme);
  }
  await first.press("ArrowRight");
  const rows = button(steps(page, "Fork 1"), /^Restore Fork 1,/);
  assert.ok(await rows.and(page.locator(":focus")).isVisible());
  const earlier = button(map, /earlier steps, checkpoints 01–24/);
  assert.equal(await earlier.getAttribute("aria-expanded"), "false");
  await firstSteps[0].press("ArrowLeft");
  assert.ok(await row(24, "Fork 1").and(page.locator(":focus")).isVisible());
  assert.equal(await earlier.getAttribute("aria-expanded"), "true");
  await railsMeetRows(paneNav);
  await row("01", "Fork 1").press("ArrowLeft");
  assert.equal(await first.getAttribute("aria-expanded"), "false");
  assert.ok(await first.and(page.locator(":focus")).isVisible());
  await first.press("ArrowRight");
  await earlier.click();
  assert.ok(await row(24, "Fork 1").isHidden());
  await saved(page, 2, 27);

  // The two forks share step 25. Restoring it while inspecting Fork 1
  // must lead Next to Fork 1's 70%, even though Fork 2 was live.
  await row(25, "Fork 1").click();
  await saved(page, 1, 25, 27);
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 26, 27);
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 27);
  await variable(page, "altitude", "70");
  // Opening a second path collapses the first in place.
  await second.press("Enter");
  assert.equal(await first.getAttribute("aria-expanded"), "false");
  assert.ok(await steps(page, "Fork 1").isHidden());
  await railsMeetRows(paneNav);
  await row(27).click();
  await saved(page, 2, 27);

  // Scrubbing into the hidden prefix reveals just the live checkpoint.
  // Opening its history still takes Next along the inspected future.
  const slider = page.getByRole("slider", { name: "Branch checkpoint" });
  await slider.press("Home");
  await saved(page, 2, 1, 27);
  const shared = button(map, /earlier steps, checkpoints 01–25/);
  assert.equal(await shared.getAttribute("aria-expanded"), "false");
  assert.equal(await row("01").getAttribute("aria-current"), "step");
  assert.ok(await row(25).isHidden());
  await shared.click();
  await row(25).click();
  await saved(page, 2, 25, 27);
  await slider.press("ArrowRight");
  await saved(page, 2, 26, 27);
  await variable(page, "altitude", "60");
  await slider.press("ArrowRight");
  await saved(page, 2, 27);
  await variable(page, "altitude", "50");
  await page.keyboard.press("Escape");
  assert.ok(await second.and(page.locator(":focus")).isVisible());
  await button(paneNav, "All steps").click();

  // All three tips and both splits fit without scrolling. The interior
  // section title and syntax error remain visible among the folded clicks.
  const [history, pane] = await map.evaluate(el => [
    el.scrollHeight,
    el.clientHeight,
  ]);
  assert.ok(history <= pane, `map is ${history}px in a ${pane}px pane`);
  assert.match(await row("03").innerText(), /Trailhead/);
  // Even a source line as wide as the pane leaves its diagnostic legible.
  const error = row("04").locator("code.error");
  assert.match(await error.innerText(), /syntax error/);
  assert.ok(await error.evaluate(el => {
    const prefix = document.createRange();
    prefix.setStart(el.firstChild, 0);
    prefix.setEnd(el.firstChild, "syntax error".length);
    return prefix.getBoundingClientRect().right <= el.getBoundingClientRect().right;
  }));
  const junctions = [row(25), row(26)];
  // Keep the first choice on Main visible even though ordinary clicks
  // surround it and the selected path took a different action here.
  assert.match(await row(26, "Main").innerText(), /Descend/);
  assert.match(await row(26).innerText(), /Climb/);
  assert.match(await row("02").innerText(), /Open Climb/);
  const tips = [row(27), row(27, "Fork 1"), row(28, "Main")];
  for (const landmark of [...junctions, ...tips])
    assert.ok(await landmark.isVisible(), landmark.toString());

  // Traversing visible rows visits the disclosure. Toggling it keeps
  // focus and leaves the runtime where it was.
  const run = button(map, /20 steps on Main, checkpoints 05–24/);
  await row(25).press("ArrowUp");
  assert.ok(await run.and(page.locator(":focus")).isVisible());
  await page.keyboard.press("Enter");
  assert.ok(await row(24).isVisible());
  await page.keyboard.press("Enter");
  assert.ok(await row(24).isHidden());
  await saved(page, 2, 27);

  // Following the parent link reaches the actual checkpoint behind the
  // disclosure. Closing the run leaves its selected checkpoint visible.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowLeft");
  assert.ok(await row(24).and(page.locator(":focus")).isVisible());
  await page.keyboard.press("Enter");
  await saved(page, 2, 24, 27);
  await run.click();
  assert.ok(await row(23).isHidden());
  assert.equal(await row(24).getAttribute("aria-current"), "step");

  // While scrubbing through shared history, only the preview peeks out.
  // Releasing saves the nested fork's choice at both later splits.
  const rail = await page.locator("#scrub").boundingBox();
  const y = rail.y + rail.height / 2;
  await page.mouse.move(rail.x + rail.width / 2, y);
  await page.mouse.down(); // Midpoint of 01–27 is 14.
  assert.equal(await row(14).getAttribute("aria-current"), "step");
  assert.equal(await run.getAttribute("aria-expanded"), "false");
  assert.ok(await row(24).isHidden());
  await variable(page, "altitude", "40");
  await page.mouse.up();
  await saved(page, 2, 14, 27);
  await page.reload();
  await saved(page, 2, 14, 27);
  await button(log, "25").click();
  await saved(page, 2, 25, 27);
  await button(page, "Next checkpoint").click();
  await saved(page, 2, 26, 27);
  await variable(page, "altitude", "60");
  await button(page, "Next checkpoint").click();
  await saved(page, 2, 27);
  await variable(page, "altitude", "50");
}
