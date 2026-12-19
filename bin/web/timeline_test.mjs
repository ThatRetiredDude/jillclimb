import assert from "node:assert/strict";
import { button, saved, submit, variable } from "./browser_steps.mjs";

export async function timeline(page) {
  const desktop = page.viewportSize();
  const stage = page.locator("#stage");
  const inspector = page.locator("#inspector");
  const editor = page.locator("#input");
  const menu = page.locator("#timeline");
  const panes = () =>
    Promise.all([
      stage.boundingBox(),
      inspector.boundingBox(),
      editor.boundingBox(),
    ]);
  async function openBranches() {
    await page.locator("#branch-toggle").click();
    await page.locator("#scrub:focus").waitFor({ state: "attached" });
  }
  async function altitude(value) {
    assert.equal(await stage.locator("h3").innerText(), `Altitude · ${value}%`);
    await variable(page, "altitude", String(value));
  }

  // Both splitters persist independently of the VM. Double-click restores
  // the responsive layout rather than pinning the current dimensions.
  const height = page.getByRole("separator", { name: "Main window height" });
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
  await button(page, "Climb +10").click();
  await saved(page, 0, 3);
  await altitude(50);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 2, 3);
  await altitude(40);
  await button(page, "Next checkpoint").click();
  await saved(page, 0, 3);
  await altitude(50);

  // Force a scrollable branch list. The explorer must not move the panes.
  for (let fork = 1; fork <= 7; fork++) {
    await button(page, "Previous checkpoint").click();
    await saved(page, fork - 1, 2, 3);
    await button(page, "Descend −10").click();
    await saved(page, fork, 3);
  }
  await altitude(30);
  await submit(page, "var marker = 7");
  await saved(page, 7, 4);
  const closed = await panes();
  await openBranches();
  assert.deepEqual(await panes(), closed);
  assert.equal(await menu.locator("#branches button").count(), 8);

  // Drag back to the shared prefix. The preview precedes mouseup, but
  // releasing outside the menu still saves this fork's choice of future.
  const rail = await menu.locator("#rail").boundingBox();
  const point = await menu.locator("#points .current").boundingBox();
  const bounds = await menu.boundingBox();
  await page.mouse.move(rail.x + rail.width, point.y + point.height / 2);
  await page.mouse.down();
  await page.mouse.move(rail.x + rail.width / 3, bounds.y + bounds.height + 30);
  await altitude(40);
  await page.mouse.up();
  await saved(page, 7, 2, 4);
  await page.reload();
  await saved(page, 7, 2, 4);
  await altitude(40);
  await openBranches();
  await page.keyboard.press("ArrowRight");
  await saved(page, 7, 3, 4);
  await altitude(30);
  await page.keyboard.press("ArrowRight");
  await saved(page, 7, 4);
  await variable(page, "marker", "7");
  await page.keyboard.press("Escape");
  await menu.waitFor({ state: "hidden" });

  // Narrow screens swap panes without losing access to earlier branches.
  await page.setViewportSize({ width: 360, height: 740 });
  await button(page, "Variables").click();
  assert.ok(await width.isHidden());
  assert.ok(await editor.isHidden());
  await openBranches();
  const mobile = await menu.boundingBox();
  assert.ok(mobile.x >= 0 && mobile.x + mobile.width <= 360);
  await menu.locator("[data-branch=\"0\"]").click();
  await saved(page, 0, 3);
  assert.ok(await menu.isHidden());
  await altitude(50);
  await button(page, "Console").click();
  assert.ok(await editor.isVisible());
  assert.ok(await inspector.isHidden());
  await page.setViewportSize(desktop);
}
