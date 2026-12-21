import assert from "node:assert/strict";
import {
  button,
  fullyVisible,
  repl,
  replBox,
  replStep,
  saved,
  submit,
  variable,
} from "./browser_steps.mjs";

// Read the rendered row: Descend, Climb, then the current altitude.
export async function controlRow(stage) {
  const [down, up, title] = await Promise.all([
    button(stage, "Descend −10").boundingBox(),
    button(stage, "Climb +10").boundingBox(),
    stage.getByRole("heading", { name: /^(Altitude|Summit)/ }).boundingBox(),
  ]);
  for (const [left, right] of [[down, up], [up, title]]) {
    assert.ok(left.x + left.width <= right.x + 1, "left to right");
    const center = left.y + left.height / 2;
    assert.ok(right.y <= center && center <= right.y + right.height, "same row");
  }
  return [down, up];
}

async function tabFromDescend(stage) {
  // Keyboard order follows the visible controls.
  await button(stage, "Descend −10").press("Tab");
  const up = button(stage, "Climb +10");
  assert.ok(await up.evaluate(el => el.matches(":focus")));
}

export async function climbScenery(page) {
  const stage = page.locator("#stage");
  async function landscape(height) {
    const scene = stage.getByRole("img", { name: `Ascent: ${height}%` });
    await page.waitForFunction(() => {
      const style = getComputedStyle(document.documentElement);
      return ["--ascent-paint", "--ascent-climber"].every(key =>
        style.getPropertyValue(key).includes("blob:"));
    });
    // Compare broad areas of color. Moving a marker alone shouldn't pass,
    // and a subpixel shift after restoration shouldn't fail.
    const png = await scene.screenshot({ animations: "disabled" });
    const colors = await page.evaluate(async png => {
      const bytes = Uint8Array.fromBase64(png);
      const frame = await createImageBitmap(new Blob([bytes]));
      const w = 12, h = 4;
      const ctx = new OffscreenCanvas(w, h).getContext("2d");
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(frame, 0, 0, w, h);
      frame.close();
      return [...ctx.getImageData(0, 0, w, h).data].filter((_, i) => i % 4 < 3);
    }, png.toString("base64"));
    const description = await scene.getAttribute("aria-description");
    assert.ok(description?.trim(), "describe the scene");
    return { colors, description };
  }
  const difference = (a, b) => a.colors.reduce(
    (sum, v, i) => sum + Math.abs(v - b.colors[i]), 0,
  ) / a.colors.length;

  // Climb from the saved welcome checkpoint without fetching new art.
  await saved(page, 0, 3);
  await button(page, "Branches").click();
  const cabin = await landscape(0);
  const trailhead = await controlRow(stage);
  await page.context().setOffline(true);
  for (let step = 4; step <= 13; step++) {
    await button(stage, "Climb +10").click();
    await saved(page, 0, step);
    if (step === 4) await tabFromDescend(stage);
    // Both targets stay under the pointer as the title gains digits.
    for (const [i, { x, y }] of (await controlRow(stage)).entries())
      assert.ok(
        Math.hypot(x - trailhead[i].x, y - trailhead[i].y) < 1,
        "button moved at step " + step,
      );
  }
  const summit = await landscape(100);
  assert.notEqual(cabin.description, summit.description);
  const change = difference(cabin, summit);
  assert.ok(change > 12, `landscape colors changed by only ${change} / 255`);

  await button(page.locator("#log"), "03").click();
  for (const restore of ["rewind", "reload"]) {
    if (restore === "reload") {
      await page.context().setOffline(false);
      await page.reload();
    }
    await saved(page, 0, 3, 13);
    const scene = await landscape(0);
    assert.equal(scene.description, cabin.description);
    assert.ok(difference(cabin, scene) < 2, restore + " cabin landscape");
  }
}

const link = (pane, name) => button(pane, "View source for " + name);
const viewer = (pane, name) => pane.getByRole("dialog", {
  name: "Source for " + name,
  exact: true,
});

export async function climbSource(page) {
  await saved(page, 0, 3);
  const cell = await page.locator("#log code").nth(1).textContent();
  const original = cell.slice(
    cell.indexOf("function Climb"), cell.lastIndexOf("}") + 1,
  );
  const input = page.locator("#input"), draft = "altitude / ";
  await input.fill(draft);
  const trigger = link(page.locator("#variables"), "Climb");
  await fullyVisible(trigger, "Climb source link");
  await trigger.press("Enter");
  const dialog = viewer(page, "Climb");
  assert.equal(await dialog.locator("code").textContent(), original);

  // Repeated tags in the outline lead to distinct click handlers.
  const outline = dialog.getByRole("navigation", { name: "JSX outline" });
  for (const [label, handler] of [
    ["Climb +10", "move(10)"],
    ["Descend −10", "move(-10)"],
  ]) {
    const target = button(outline, "<button> " + label);
    await target.press("Enter");
    assert.equal(await target.getAttribute("aria-current"), "location");
    const line = dialog.locator(".source-line.selected");
    assert.ok((await line.textContent()).includes(handler), label);
  }

  // Copy only the function. Viewing it leaves the draft and cursor intact.
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"], {
    origin: new URL(page.url()).origin,
  });
  await button(dialog, "Copy source").click();
  await page.waitForFunction(async source =>
    await navigator.clipboard.readText() === source, original);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });
  await trigger.and(page.locator(":focus")).waitFor();
  assert.equal(await input.inputValue(), draft);
  await saved(page, 0, 3);

  // Reflow to a width where the map hides Variables. The reader must
  // stay operable and Escape must return to a visible, focused binding.
  await trigger.press("Enter");
  await page.setViewportSize({ width: 320, height: 568 });
  const close = button(dialog, "Close source");
  const controls = close.or(button(dialog, "Copy source"));
  await fullyVisible(controls, "source controls");
  await page.keyboard.press("Escape");
  await fullyVisible(trigger.and(page.locator(":focus")), "return to Variables");
  await trigger.click();
  await close.click();
  await trigger.and(page.locator(":focus")).waitFor();
}

export async function sourceHistory(page) {
  // An alias survives reassignment and reload. Its display name, toString
  // and body are all guest-controlled. Reading it should have no effects.
  const original = `function Lookout() {
  probes++;
  return <button>🐾 tracks</button>;
}`;
  const ridge = "() => <p title='North'>Ridge</p>";
  const valley = "() => <p title='South'>Valley</p>";
  await submit(page, `var probes = 0, Scene = /* 🏔 */ ${original};
Scene.toString = () => ++probes;
var Alias = Scene, native = Date, bound = Scene.bind(null);
var proxy = new Proxy(Scene, {});`);
  await saved(page, 0, 3);
  await submit(page, "Scene = " + ridge);
  await saved(page, 0, 4);
  await page.reload();
  await saved(page, 0, 4);
  await link(page, "Alias").click();
  const alias = viewer(page, "Alias");
  const code = alias.locator("code");
  assert.equal(await code.textContent(), original);
  assert.equal(await code.getByRole("button").count(), 0, "JSX stays inert");
  await button(alias, "Close source").click();
  for (const name of ["native", "bound", "proxy"])
    assert.ok(await link(page, name).isHidden(), name);

  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 3, 4);
  await submit(page, "Scene = " + valley);
  await saved(page, 1, 4);
  await variable(page, "probes", "0");

  // Both definitions of Scene can be read together. Scrubbing Main changes
  // only Main's viewer, then closes it at the step before the binding exists.
  const main = "Main", fork = "Fork 1";
  const scene = path => viewer(repl(page, path), "Scene");
  const text = path => scene(path).locator("code").textContent();
  await button(page, "Branches").click();
  await replBox(page, main).check();
  await button(repl(page, main), "Latest step on Main").click();
  for (const path of [main, fork]) {
    await replStep(page, path, 4, 4);
    const pane = repl(page, path);
    await pane.getByRole("tab", { name: "Variables" }).click();
    await link(pane, "Scene").click();
  }
  assert.equal(await text(main), ridge);
  assert.equal(await text(fork), valley);

  const slider = repl(page, main).getByRole("slider");
  await slider.press("ArrowLeft");
  await replStep(page, main, 3, 4);
  assert.equal(await text(main), original);
  await slider.press("ArrowLeft");
  await replStep(page, main, 2, 4);
  assert.ok(await scene(main).isHidden());
  assert.ok(await slider.and(page.locator(":focus")).isVisible());
  assert.equal(await text(fork), valley);
}
