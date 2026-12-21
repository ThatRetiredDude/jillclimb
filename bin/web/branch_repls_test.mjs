import assert from "node:assert/strict";
import {
  button,
  differenceJump,
  focusRepl,
  fullyVisible,
  localDifference,
  repl,
  replBox,
  replStep,
  saved,
  setMapOpen,
  showTiles,
  submit,
  variable,
} from "./browser_steps.mjs";

const up = "Climb +10";
const down = "Descend −10";
const draft = "altitude / ";

// Main reaches 50 and Fork 1 reaches 30. Leave Fork 1 at 40
// with an unfinished input to carry into its tile.
async function diverge(page) {
  const stage = page.locator("#stage");
  const back = button(page, "Previous checkpoint");
  await button(stage, up).click();
  await saved(page, 0, 3);
  await back.click();
  await saved(page, 0, 2, 3);
  await button(stage, down).click();
  await saved(page, 1, 3);
  await back.click();
  await saved(page, 1, 2, 3);
  await page.locator("#input").fill(draft);
}

async function open(page, first, ...rest) {
  // A fork created or restored in solo already has its own tab.
  // Choose these panes in the requested reading order.
  await setMapOpen(page, true);
  const map = page.getByRole("navigation", { name: "Branches" });
  const firstBox = replBox(page, first);
  await firstBox.check();
  for (const box of await map.getByRole("checkbox").all())
    if (!(await box.and(firstBox).count())) await box.uncheck();
  for (const path of rest) await replBox(page, path).check();
}

const input = (page, path) =>
  repl(page, path).getByRole("textbox", { name: "JavaScript for " + path });
const guest = (page, path) =>
  repl(page, path).getByRole("region", { name: path + " window" });
const tab = (page, path, view) =>
  repl(page, path).getByRole("tab", { name: view });

async function run(page, path, source) {
  await tab(page, path, "Console").click();
  await input(page, path).fill(source);
  const prompt = repl(page, path).locator(".session-prompt");
  await button(prompt, /^(Run|Fork & run)$/).click();
}

async function result(page, path, step, expected) {
  await replStep(page, path, step, step);
  const card = repl(page, path);
  await tab(page, path, "Console").click();
  const entry = card.locator(".session-log article").last();
  assert.equal(await entry.locator("pre").innerText(), expected, path);
}

const main = "Main";
const fork = "Fork 1";
const child = "Fork 2";
const pair = [main, fork];

export async function returnToMain(page) {
  await diverge(page);
  await setMapOpen(page, true);
  assert.ok(await replBox(page, fork).isChecked());
  assert.ok(await page.locator("#workspace-tiles").isHidden());
  await replBox(page, main).check();

  // Sliders can be linked. Step buttons and Latest are always local.
  await page.getByRole("checkbox", { name: "Link sliders" }).check();
  await repl(page, main).getByRole("slider").press("Home");
  for (const path of pair) await replStep(page, path, 1, 3);
  await button(page, "Latest step on Main").click();
  await replStep(page, main, 3, 3);
  assert.ok(await repl(page, main).getByRole("slider")
    .and(page.locator(":focus")).isVisible());
  await replStep(page, fork, 1, 3);
  await button(page, "Next step on Fork 1").click();
  await replStep(page, main, 3, 3);
  await button(page, "Previous step on Main").click();
  for (const path of pair) await replStep(page, path, 2, 3);

  await tab(page, main, "Console").click();
  const mainDraft = "altitude + ";
  await input(page, main).fill(mainDraft);
  await tab(page, fork, "Console").click();
  assert.equal(await input(page, fork).inputValue(), draft);

  // Main means "where I left Main", even after unchecking it.
  for (const tiled of [true, false]) {
    if (!tiled) await replBox(page, main).uncheck();
    const prompt = tiled ? input(page, fork) : page.locator("#input");
    const forkDraft = draft + (tiled ? "2" : "3");
    await prompt.fill(forkDraft);
    await fullyVisible(page.locator("#workspace-main"), "Main in either layout");
    await focusRepl(page, main);
    await saved(page, 0, 2, 3);
    await page.locator("#stage").getByRole("img", { name: "Ascent: 40%" })
      .waitFor();
    assert.ok(await repl(page, fork).isHidden());
    assert.equal(await page.locator("#input").inputValue(), mainDraft);

    if (tiled) await showTiles(page);
    else await replBox(page, main).check();
    await replStep(page, fork, 2, 3);
    assert.equal(await input(page, fork).inputValue(), forkDraft);
  }

  // "Draft only" brings the draft into view even from solo Main.
  // Discarding it checks Main again with its cursor and input intact.
  await button(page, "Fork in new pane from Fork 1").click();
  await focusRepl(page, main);
  await saved(page, 0, 2, 3);
  await button(page, "Draft only").click();
  for (const path of pair) assert.ok(!(await replBox(page, path).isChecked()));
  await fullyVisible(repl(page, "New fork"), "last pane");
  await button(page, "Discard draft fork").click();
  await saved(page, 0, 2, 3);
  assert.ok(await replBox(page, main).isChecked());
  assert.ok(await replBox(page, main).isDisabled());
  assert.equal(await page.locator("#input").inputValue(), mainDraft);
}

export async function singleRepl(page) {
  // Only Main exists. Open a draft beside it on a phone.
  await page.setViewportSize({ width: 320, height: 568 });
  await setMapOpen(page, true);
  const pane = page.getByRole("navigation", { name: "Branches" });
  assert.equal(await pane.getByRole("checkbox").count(), 0);
  await focusRepl(page, main);
  assert.ok(await pane.isHidden());
  assert.ok(await page.locator("#workspace-tiles").isHidden());
  await page.locator("#fork-here").click();
  assert.ok(await page.locator(".saved-bar").isHidden());
  await replStep(page, main, 2, 2);
  const card = repl(page, main);
  const initial = card.getByRole("tab", { name: "UI", selected: true });
  assert.ok(await initial.isVisible());
  assert.ok(await card.getByRole("log").isHidden());
  assert.ok(await input(page, main).isHidden());
  assert.ok(await card.locator(".session-vars").isHidden());
  // The compact desktop layout still gives touch users full targets.
  const controls = card.getByRole("tab")
    .or(card.getByRole("slider"))
    .or(card.locator("figcaption").getByRole("button"));
  assert.equal(await controls.count(), 8);
  for (const control of await controls.all()) {
    const { width, height } = await control.boundingBox();
    assert.ok(width >= 44 && height >= 44, await control.innerText());
  }
  await guest(page, main).getByRole("img", { name: "Ascent: 40%" }).waitFor();
  const picture = await guest(page, main).boundingBox();
  assert.ok((await initial.boundingBox()).y >= picture.y + picture.height);
  await initial.press("Tab");
  const panel = card.getByRole("tabpanel", { name: "UI" });
  assert.ok(await panel.and(page.locator(":focus-within")).isVisible());
  for (const label of [down, up]) {
    await page.keyboard.press("Tab");
    const control = button(guest(page, main), label);
    assert.ok(await control.and(page.locator(":focus")).isVisible());
  }
  const invalid = "<script />";
  await run(page, main, invalid);
  await repl(page, main).getByText(/unsupported window element: script/)
    .waitFor();
  await replStep(page, main, 2, 2);
  assert.equal(await input(page, main).inputValue(), invalid);

  // Even with the same label and ID as the workspace submitter, this
  // guest button runs only its own callback.
  await run(
    page,
    main,
    'var n = 0; <button id="run" onClick={() => n++}>Run</button>',
  );
  await replStep(page, main, 3);
  assert.ok(await guest(page, main).isHidden());
  await tab(page, main, "UI").click();
  await button(guest(page, main), "Run").tap();
  await replStep(page, main, 4);
  await run(page, main, "n");
  await result(page, main, 5, "1");

  // A pending rejection belongs to this VM. Handling it clears
  // the same warning in both views.
  const warning = card.getByText("unhandled promise rejection");
  await run(page, main, "var p = Promise.reject(); n");
  await result(page, main, 6, "1");
  assert.ok(await warning.isVisible());
  await setMapOpen(page, true);
  await setMapOpen(page, false);
  assert.ok(await warning.isVisible());
  await focusRepl(page, main);
  await saved(page, 0, 6);
  assert.ok(await page.locator("#rejections").isVisible());
  await showTiles(page);
  await run(page, main, "p.catch(() => {}); n");
  await result(page, main, 7, "1");
  assert.ok(await warning.isHidden());

  // Folding a multiline input leaves every log line and the result visible.
  await run(page, main, "console.log(n)\nconsole.log(2 * n)\n3 * n");
  await replStep(page, main, 8, 8);
  const entry = card.locator("article").last();
  assert.ok(await entry.locator("code").isHidden());
  assert.deepEqual(
    await entry.locator("pre:visible").allTextContents(),
    ["1\n2", "3"],
  );
  await focusRepl(page, main);
  await saved(page, 0, 8);
  await button(page.locator("#stage"), "Run").click();
  await saved(page, 0, 9);
  await submit(page, "n");
  await saved(page, 0, 10);
  await showTiles(page);
  await result(page, main, 10, "2");
  await setMapOpen(page, true);
  assert.equal(await pane.getByRole("checkbox").count(), 0);
  assert.ok(await button(pane, /^Inspect Main\./).isVisible());
}

async function descents(page) {
  const stage = page.locator("#stage");
  const paths = [main];
  // Make six pictures at different altitudes by descending from
  // successively earlier points on Main's climb.
  for (let step = 3; step <= 7; step++) {
    await button(stage, up).click();
    await saved(page, 0, step);
  }
  let tip = 7;
  for (let id = 1; id <= 5; id++) {
    const depth = 7 - id;
    await button(page.locator("#log"), "0" + depth).click();
    await saved(page, id - 1, depth, tip);
    await button(stage, down).click();
    tip = depth + 1;
    await saved(page, id, tip);
    paths.push("Fork " + id);
  }
  return paths;
}

export async function sixRepls(page) {
  await page.setViewportSize({ width: 1130, height: 720 });
  const paths = await descents(page);
  await open(page, ...paths);
  await button(page, "All latest").click();

  // Before a card can scroll into view, all six scenes and tab strips fit.
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const heights = [90, 70, 60, 50, 40, 30];
  for (const [i, path] of paths.entries()) {
    const ui = guest(page, path);
    const name = "Ascent: " + heights[i] + "%";
    const drawing = ui.getByRole("img", { name });
    await drawing.waitFor();
    const tabs = repl(page, path).getByRole("tablist");
    await fullyVisible(tabs.or(tabs.getByRole("tab")), path + " tabs");
    await fullyVisible(drawing.or(ui.getByRole("button")), path + " guest");
  }

  // Visual and keyboard reading order agree across and down the grid.
  const bounds = role => gallery.getByRole(role).evaluateAll(els =>
    els.map(el => el.getBoundingClientRect().toJSON())
  );
  const cards = await tiles(page, paths);
  assert.ok(cards[0].y === cards[1].y && cards[5].y > cards[1].y);

  // At the split all six local readouts fit alongside their drawings
  // and live controls. Returning to tips restores the dense view.
  await differenceJump(page, 3).click();
  for (const path of paths) {
    await replStep(page, path, 3);
    const note = localDifference(page, path);
    const ui = guest(page, path);
    const controls = ui.getByRole("img").or(ui.getByRole("button"));
    await note.waitFor();
    await fullyVisible(note.or(controls), path + " at split");
    const fits = await ui.evaluate(el =>
      el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight
    );
    assert.ok(fits, path + " fits its tile with the split readout open");
    // The new altitude is at the end of the result. A clipped
    // common prefix would hide how these paths differ.
    const result = note.locator("code");
    assert.ok(await result.evaluate(el => el.scrollWidth <= el.clientWidth),
      path + " altitude fits at the split");
  }
  await button(gallery, "All latest").click();

  // Click in screen coordinates. Nothing gets auto-scrolled and a
  // neighboring card cannot silently cover the intended control.
  for (const [i, path] of paths.entries()) {
    const delta = i % 2 ? -10 : 10;
    const ui = guest(page, path);
    const rect = await button(ui, delta > 0 ? up : down).boundingBox();
    await page.mouse.click(rect.x + rect.width / 2, rect.y + rect.height / 2);
    const name = "Ascent: " + (heights[i] + delta) + "%";
    await ui.getByRole("img", { name }).waitFor();
  }

  // Showing Stop beside the tabs leaves both the tab strips and
  // the guest's click targets at their original screen positions.
  const last = paths.at(-1);
  const control = await button(guest(page, last), up).elementHandle();
  const before = await control.boundingBox();
  const strips = await bounds("tablist");
  await run(page, last, "while (true) {}");
  await tab(page, last, "UI").click();
  assert.deepEqual(await bounds("tablist"), strips);
  assert.deepEqual(await control.boundingBox(), before);
  const card = repl(page, last);
  const stop = button(card, /Stop$/);
  await fullyVisible(card.getByRole("tab").or(stop), last + " running");
  await tab(page, last, "Variables").click();
  await stop.click();
  await card.locator(".session-note").getByText(/stopped/i).waitFor();

  // The same branch destinations fold into a list on a phone.
  // Choosing one leaves Tiles, preserving the stopped prompt.
  await setMapOpen(page, false);
  await page.setViewportSize({ width: 320, height: 568 });
  const list = page.locator("#fork-list-toggle");
  await list.waitFor();
  await fullyVisible(
    list.or(page.locator("#workspace-main, #workspace-tiles")),
    "all destinations accessible at 320px",
  );
  await focusRepl(page, last);
  await saved(page, 5, 4);
  assert.equal(await list.innerText(), last);
  assert.equal(await list.getAttribute("aria-current"), "true");
  assert.equal(await page.locator("#input").inputValue(), "while (true) {}");
  await list.click();
  const direct = button(page.locator("#workspace-tabs"), last);
  await direct.press("Escape");
  assert.ok(await list.and(page.locator(":focus")).isVisible());
  assert.ok(await direct.isHidden());
  await page.setViewportSize({ width: 1440, height: 800 });
  await direct.waitFor();
  assert.equal(await direct.getAttribute("aria-current"), "true");
  assert.ok(await list.isHidden());
}

// Measure from below the comparison toolbar. Scrolling to a different
// card shouldn't count as moving a pane in the layout.
async function tiles(page, paths) {
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const last = await gallery.getByRole("figure").last().elementHandle();
  await last.waitForElementState("stable");
  const { width, height, unused, cards } = await gallery.evaluate(el => {
    const { left, width, bottom, y } = el.getBoundingClientRect();
    const bar = el.querySelector(".saved-bar").getBoundingClientRect();
    const top = y + bar.height;
    return {
      width,
      height: bottom - top,
      unused: el.parentElement.getBoundingClientRect().bottom - bottom,
      cards: Array.from(el.querySelectorAll("figure"), card => {
        const rect = card.getBoundingClientRect();
        return {
          path: card.ariaLabel,
          x: rect.left - left,
          y: rect.top - top,
          width: rect.width,
          height: rect.height,
        };
      }),
    };
  });
  // One shared border plus rounding to the browser's layout unit.
  const seam = 1 + 1 / 64;
  assert.ok(unused <= seam, unused + "px unused below comparison");
  for (const c of cards) assert.ok(c.width > 0 && c.height > 0, c.path);
  assert.deepEqual(cards.map(c => c.path), paths, "DOM order");
  const visual = [...cards].sort((a, b) => a.y - b.y || a.x - b.x);
  assert.deepEqual(visual.map(c => c.path), paths, "reading order");

  // Between any two horizontal pane edges, tiles must cover exactly
  // the available width. A shared border can overlap by one pixel.
  const edges = cards.flatMap(c => [c.y, c.y + c.height]);
  const cuts = [0, ...edges, height].sort((a, b) => a - b);
  assert.ok(cuts[0] >= -seam && cuts.at(-1) <= height + seam);
  for (const [i, lo] of cuts.slice(0, -1).entries()) {
    const hi = cuts[i + 1];
    if (hi - lo <= seam) continue;
    const y = (lo + hi) / 2;
    const row = cards.filter(c => c.y < y && y < c.y + c.height)
      .sort((a, b) => a.x - b.x);
    let end = 0;
    for (const c of row) {
      assert.ok(
        Math.abs(c.x - end) <= seam,
        c.path + " starts at " + c.x + ", expected " + end + " at y=" + y,
      );
      end = c.x + c.width;
    }
    assert.ok(
      Math.abs(end - width) <= seam,
      "filled " + end + " of " + width + "px at y=" + y,
    );
  }
  return cards;
}

const area = c => c.width * c.height;

function extraRoom(cards, deepest, smaller) {
  const deep = cards.find(c => c.path === deepest);
  const small = cards.find(c => c.path === smaller);
  const sizes = cards.map(c => c.path + " " + c.width + "×" + c.height);
  const expected = deepest + " should be largest among " + sizes.join(", ");
  // A border or rounding difference between equal tiles doesn't count.
  assert.ok((deep.width - 1) * (deep.height - 1) > area(small), expected);
  for (const card of cards)
    assert.ok((deep.width + 1) * (deep.height + 1) >= area(card), expected);
}

export async function depthLayout(page) {
  await page.setViewportSize({ width: 1280, height: 900 });
  await descents(page);

  // Fork 1 has seven steps. Fork 6 has just four but gets the
  // extra room because it is a fork of a fork.
  const stage = page.locator("#stage");
  await button(stage, up).click();
  await saved(page, 5, 4);
  await button(page, "Previous checkpoint").click();
  await saved(page, 5, 3, 4);
  await button(stage, down).click();
  await saved(page, 6, 4);
  const nested = "Fork 6";
  const source = "Fork 3";
  const picks = [fork, nested, source];
  await open(page, fork);
  await saved(page, 1, 5, 7);
  assert.ok(await page.locator("#workspace-tiles").isHidden());
  for (const path of picks.slice(1)) await replBox(page, path).check();
  await button(page, "All latest").click();
  const before = await tiles(page, picks);
  extraRoom(before, nested, fork);

  // Fork again from inside the third pane. The new branch ties
  // Fork 6 in ancestry and has more steps. Keep the pane in place.
  await button(guest(page, source), down).click();
  await replStep(page, source, 6);
  await repl(page, source).getByRole("slider").press("ArrowLeft");
  await replStep(page, source, 5, 6);
  await button(guest(page, source), up).click();
  const longer = "Fork 7";
  await replStep(page, longer, 6);
  const trio = [fork, nested, longer];
  const held = before.map(c => c.path === source ? { ...c, path: longer } : c);
  assert.deepEqual(await tiles(page, trio), held);
  await repl(page, longer).getByRole("slider").press("Home");
  await replStep(page, longer, 1, 6);
  await tab(page, fork, "Console").click();
  const editor = input(page, fork);
  await editor.fill(draft);
  await editor.press("Shift+ArrowLeft");
  assert.deepEqual(await tiles(page, trio), held);

  // On resize, the longer path breaks the tie even while rewound
  // to 01. The other REPL keeps focus and its text selection.
  await page.setViewportSize({ width: 1440, height: 800 });
  extraRoom(await tiles(page, trio), longer, nested);
  assert.ok(await editor.and(page.locator(":focus")).isVisible());
  const range = await editor.evaluate(e => [e.selectionStart, e.selectionEnd]);
  assert.deepEqual(range, [draft.length - 1, draft.length]);

  const five = [...trio, child, "Fork 4"];
  for (const path of five.slice(3)) await replBox(page, path).check();
  await button(page, "Latest step on Fork 4").click();
  const full = await tiles(page, five);
  extraRoom(full, longer, "Fork 4");

  // An explicit expansion takes priority over the automatic sizing.
  await button(repl(page, nested), "Enlarge tile for " + nested).click();
  const layout = await tiles(page, five);
  const expanded = layout.find(c => c.path === nested);
  const width = Math.max(...layout.map(c => c.x + c.width));
  assert.ok(expanded.width >= width - 1);
  await button(repl(page, nested), "Restore tile size for " + nested).click();
  await focusRepl(page, fork);
  const prompt = page.locator("#input");
  assert.equal(await prompt.inputValue(), draft);
  const selection = el => [el.selectionStart, el.selectionEnd];
  assert.deepEqual(await prompt.evaluate(selection), range);
  await page.getByRole("separator", { name: "Window height" })
    .press("ArrowDown");
  await showTiles(page);
  assert.deepEqual(await tiles(page, five), full);
  assert.deepEqual(await editor.evaluate(selection), range);

  // Closing just the sidebar gives the same five REPLs more room.
  await setMapOpen(page, false);
  const totalArea = cards => cards.reduce((sum, c) => sum + area(c), 0);
  assert.ok(totalArea(await tiles(page, five)) > totalArea(full));
  await setMapOpen(page, true);
  assert.deepEqual(await tiles(page, five), full);

  // On a short viewport the comparison can scroll vertically. We
  // can still use the last window without clipping its controls.
  await page.setViewportSize({ width: 1130, height: 400 });
  await tiles(page, five);
  await replStep(page, "Fork 4", 4, 4);
  const last = guest(page, "Fork 4");
  await last.evaluate(el => el.scrollIntoView({ block: "center" }));
  await fullyVisible(page.locator("#workspace-main"), "Main at last pane");
  await fullyVisible(last.getByRole("button"), "last guest controls");
  await button(last, up).click();
  await replStep(page, "Fork 4", 5, 5);
  await replStep(page, longer, 1, 6);
  assert.equal(await editor.inputValue(), draft);
  await replStep(page, nested, 4, 4);

  // Removing a pick in solo leaves us at the same checkpoint.
  // On returning to tiles, the remaining picks fill the space.
  await focusRepl(page, longer);
  await replBox(page, child).uncheck();
  assert.ok(await page.locator("#saved-windows").isHidden());
  await saved(page, 7, 1, 6);
  await showTiles(page);
  await tiles(page, five.filter(path => path !== child));

  // Seven picks in nine spaces. Both nested paths come last in
  // reading order, and there is room to make both of them larger.
  await page.setViewportSize({ width: 1130, height: 960 });
  await replBox(page, nested).uncheck();
  await replBox(page, longer).uncheck();
  const more = [main, source, child, nested, longer];
  for (const path of more) await replBox(page, path).check();
  const seven = await tiles(page, [fork, "Fork 4", ...more]);
  extraRoom(seven, longer, main);
  extraRoom(seven.filter(c => c.path !== longer), nested, main);
  await replStep(page, longer, 1, 6);
}

export async function independentRepls(page) {
  await diverge(page);
  await open(page, ...pair);

  for (const path of pair) await replStep(page, path, 2, 3);
  await button(page, "All latest").click();

  // Submit both before either worker reply can reach the page.
  // Reload below to check that IndexedDB retained both appends.
  const runs = [];
  for (const path of pair) {
    await replStep(page, path, 3);
    const card = repl(page, path);
    const ui = card.getByRole("tab", { name: "UI", selected: true });
    assert.ok(await ui.isVisible());
    await tab(page, path, "Console").click();
    if (path === fork) assert.equal(await input(page, path).inputValue(), draft);
    await input(page, path).fill("var reading = altitude; reading");
    const run = button(card, "Run");
    assert.ok(await run.isEnabled());
    runs.push(await run.elementHandle());
  }
  await page.evaluate(buttons => buttons.forEach(b => b.click()), runs);
  await result(page, main, 4, "50");
  await result(page, fork, 4, "30");

  // Tabs belong to each REPL. Reading Variables leaves the other
  // console open, and hides only this card's log and prompt.
  const left = repl(page, main);
  const right = repl(page, fork);
  await tab(page, main, "Console").focus();
  for (const [key, name] of [
    ["Home", "UI"],
    ["ArrowLeft", "Variables"],
    ["ArrowRight", "UI"],
    ["End", "Variables"],
  ]) {
    await page.keyboard.press(key);
    const selected = left.getByRole("tab", { name, selected: true });
    assert.ok(await selected.and(page.locator(":focus")).isVisible(), key);
  }
  assert.ok(await left.getByRole("log").isHidden());
  assert.ok(await input(page, main).isHidden());
  const reading = left.locator(".session-vars .binding").filter({
    has: page.getByText("reading", { exact: true }),
  });
  assert.equal(await reading.locator(".value:visible").innerText(), "50");
  assert.ok(await right.locator(".session-log").isVisible());
  await tab(page, main, "Console").click();

  // Each live window has its own callbacks. Its editor keeps its
  // draft across the click, then evaluates it against the new state.
  await input(page, main).fill("altitude - reading");
  await input(page, fork).fill("altitude + reading");
  await tab(page, main, "UI").click();
  await button(guest(page, main), up).click();
  await replStep(page, main, 5);
  await replStep(page, fork, 4);
  assert.equal(await input(page, fork).inputValue(), "altitude + reading");
  await tab(page, fork, "UI").click();
  await button(guest(page, fork), down).click();
  await replStep(page, fork, 5);
  const readings = [[main, 60, "10"], [fork, 20, "50"]];
  for (const [path, altitude, expected] of readings) {
    const name = "Ascent: " + altitude + "%";
    assert.ok(await guest(page, path).getByRole("img", { name }).isVisible());
    await tab(page, path, "Console").click();
    await input(page, path).press("Enter");
    await result(page, path, 6, expected);
  }

  // Interleaved recall restores each editor's own unfinished line.
  for (const path of pair) {
    await input(page, path).fill(path);
    await input(page, path).press("ArrowUp");
  }
  assert.equal(await input(page, main).inputValue(), "altitude - reading");
  assert.equal(await input(page, fork).inputValue(), "altitude + reading");
  for (const path of pair) {
    await input(page, path).press("ArrowDown");
    assert.equal(await input(page, path).inputValue(), path);
  }

  // Hide a rewound REPL and pick it again. Running its draft starts
  // a child before 'reading' existed. The old tip remains available.
  await button(right.locator(".session-log"), "03").click();
  await replStep(page, fork, 3, 6);
  const hasReading = '"reading" in globalThis';
  await input(page, fork).fill(hasReading);
  await replBox(page, fork).uncheck();
  assert.ok(await right.isHidden());
  await replBox(page, fork).check();
  await replStep(page, fork, 3, 6);
  assert.equal(await input(page, fork).inputValue(), hasReading);
  assert.ok(await button(right, "Fork & run").isVisible());
  await input(page, fork).press("Enter");
  await result(page, child, 4, "false");
  assert.ok(await replBox(page, child).isChecked());
  assert.ok(!(await replBox(page, fork).isChecked()));
  await replStep(page, main, 6, 6);

  // Continue all three saved VMs from disk, including the future
  // we stepped back from. Evaluations read their restored globals.
  await page.reload();
  await saved(page, 2, 4);
  await open(page, ...pair, child);
  const totals = [[main, 6, "110"], [fork, 6, "50"], [child, 4, "30"]];
  for (const [path, step, expected] of totals) {
    await replStep(page, path, step, step);
    await run(page, path, "altitude + (globalThis.reading ?? 0)");
    await result(page, path, step + 1, expected);
  }
  // Leave Main rewound. Focus its Variables tab after using a
  // different REPL. Even without a run, reload should return to Main.
  await repl(page, main).getByRole("slider").press("ArrowLeft");
  await replStep(page, main, 6, 7);
  await run(page, child, "altitude");
  await result(page, child, 6, "30");
  await saved(page, 2, 6);
  await tab(page, main, "Variables").click();
  await saved(page, 0, 6, 7);
  await page.reload();
  await saved(page, 0, 6, 7);
  await variable(page, "altitude", "60");

  // Hide Main after submitting from its past, before the worker reply.
  // The new branch is saved without reopening the hidden REPL.
  await open(page, ...pair, child);
  await tab(page, main, "Console").click();
  await input(page, main).fill("altitude + 1");
  await page.evaluate(([run, box]) => {
    run.click();
    box.click();
  }, [
    await button(left, "Fork & run").elementHandle(),
    await replBox(page, main).elementHandle(),
  ]);
  const hidden = replBox(page, "Fork 3");
  await hidden.waitFor();
  assert.ok(!(await hidden.isChecked()));
  assert.ok(await left.isHidden());
  assert.ok(await repl(page, "Fork 3").isHidden());
  await hidden.check();
  await result(page, "Fork 3", 7, "61");
}

export async function independentStop(page) {
  await diverge(page);
  await open(page, ...pair);
  await button(page, "All latest").click();
  await button(page, "Fork in new pane from Fork 1").click();
  const candidate = "New fork";
  await page.locator("#status").filter({ hasText: "Unsaved fork" }).waitFor();
  assert.ok(await repl(page, candidate).getByRole("slider").isHidden());
  const spin = "altitude = -1; while (true) {}";
  const stop = path => button(repl(page, path), /Stop$/);
  const halted = path =>
    repl(page, path).locator(".session-note").filter({ hasText: /stopped/i });
  for (const path of [main, fork, candidate]) {
    await run(page, path, spin);
    await stop(path).waitFor();
  }
  assert.ok(await button(page, "Discard draft fork").isDisabled());

  // Interrupt the candidate from Variables. It has no committed
  // branch and can retry from its original VM while the others run.
  await tab(page, candidate, "Variables").click();
  await stop(candidate).click();
  await halted(candidate).waitFor();
  assert.ok(await replBox(page, child).isHidden());
  assert.ok(await stop(main).isEnabled());

  // With the draft focused, Branches still reports its hidden parent's run.
  await replBox(page, fork).uncheck();
  assert.ok(await repl(page, fork).isHidden());
  const parent = button(page, /^Inspect Fork 1\./);
  assert.match(await parent.innerText(), /Running…/);
  await replBox(page, fork).check();
  assert.ok(await stop(fork).isEnabled());

  await run(page, candidate, "altitude");
  await result(page, child, 4, "30");

  // A busy slider retains its branch color and checkpoint in either view.
  async function locked(slider) {
    assert.ok(await slider.isDisabled());
    assert.ok(await slider.evaluate(el => !el.matches(":disabled")));
    const before = await slider.inputValue();
    await slider.press("Home");
    assert.equal(await slider.inputValue(), before);
  }
  await locked(repl(page, main).getByRole("slider"));

  // A seek into an unchecked branch opens its REPL in tiles. Main's
  // running REPL stays on screen at its current step.
  await replBox(page, child).uncheck();
  await tab(page, main, "UI").click();
  const pane = page.getByRole("navigation", { name: "Branches" });
  await button(pane, /^Inspect Fork 2\./).click();
  await button(pane, /^Restore Fork 2, checkpoint 03\./).click();
  await replStep(page, child, 3, 4);
  assert.ok(await replBox(page, child).isChecked());
  assert.ok(await stop(main).isEnabled());
  await button(pane, /^Restore Fork 2, checkpoint 04\./).click();
  await replStep(page, child, 4, 4);
  await button(pane, /^Inspect Fork 2\./).click();

  // The same running session can be stopped from the full editor.
  await focusRepl(page, main);
  await locked(page.locator("#scrub"));
  await button(page.locator("#console"), /Stop$/).click();
  await saved(page, 0, 3);
  assert.equal(await page.locator("#input").inputValue(), spin);
  await submit(page, "altitude");
  await saved(page, 0, 4);
  await showTiles(page);
  await result(page, main, 4, "50");
  await result(page, child, 4, "30");

  // The remaining Stop is also reachable from the UI tab.
  await tab(page, fork, "UI").click();
  await stop(fork).click();
  await halted(fork).waitFor();
  await replStep(page, fork, 3, 3);
  await run(page, fork, "altitude");
  await result(page, fork, 4, "30");
  await page.reload();
  await saved(page, 1, 4);
  await open(page, main, child);
  await result(page, main, 4, "50");
  await result(page, child, 4, "30");
}

export async function competingFutures(page) {
  await diverge(page);
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 3);
  const stale = await page.context().newPage();
  await stale.goto(page.url());
  await saved(stale, 1, 3);
  await open(stale, ...pair);

  // Discarding a prospective fork spends neither a checkpoint nor
  // a branch ID. Starting it again still leaves the source editable.
  await page.locator("#fork-here").click();
  await button(page, "Discard draft fork").click();
  await saved(page, 1, 3);
  await setMapOpen(page, true);
  assert.ok(await replBox(page, child).isHidden());
  await focusRepl(page, fork);
  await page.locator("#fork-here").click();

  // A prospective fork with a draft asks before discarding it.
  const path = "New fork";
  await tab(page, path, "Console").click();
  await input(page, path).fill(draft);

  // The draft stays reachable when its parent is no longer tiled.
  await replBox(page, fork).uncheck();
  await focusRepl(page, main);
  assert.ok(await page.locator("#fork-here").isDisabled());
  await button(page, "Tiles · 1 · draft").click();
  assert.equal(await input(page, path).inputValue(), draft);
  await replBox(page, fork).check();
  await button(page, "Discard draft fork").click();
  await button(page.getByRole("dialog"), "Cancel").click();
  assert.equal(await input(page, path).inputValue(), draft);
  await tab(page, path, "UI").click();

  const candidate = guest(page, path);
  await button(guest(page, fork), up).click();
  await replStep(page, fork, 4, 4);
  await candidate.getByRole("img", { name: "Ascent: 30%" }).waitFor();
  await button(candidate, down).click();
  await replStep(page, child, 4, 4);
  await replStep(page, fork, 4, 4);

  // A stale tab can continue locally without replacing either future.
  await run(stale, fork, "altitude = 7");
  await result(stale, fork, 4, "7");
  await stale.locator("#status").filter({ hasText: "Not saved" }).waitFor();
  const note = repl(stale, fork).locator(".session-note");
  assert.match(await note.innerText(), /another tab|not saved/i);
  await stale.reload();
  await saved(stale, 2, 4);
  await variable(stale, "altitude", "20");
  await open(stale, ...pair);
  await run(stale, fork, "altitude");
  await result(stale, fork, 5, "40");
}
