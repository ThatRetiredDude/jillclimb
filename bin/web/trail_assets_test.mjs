import assert from "node:assert/strict";
import {
  button,
  focusRepl,
  repl,
  replBox,
  replStep,
  saved,
  setMapOpen,
  submit,
} from "./browser_steps.mjs";

export async function trailAssets(page) {
  const stage = page.locator("#stage");
  // Wait for actual paint layers, not just image requests or filename props.
  async function images(root, count, height = 10) {
    const scene = root.getByRole("img", { name: "Ascent: " + height + "%" });
    const urls = await page.waitForFunction(([el, count]) => {
      const images = [...el.querySelectorAll("*")]
        .map(layer => getComputedStyle(layer).backgroundImage)
        .filter(image => image.startsWith("url("));
      return el.isConnected && images.length === count ? images : null;
    }, [await scene.elementHandle(), count]);
    return urls.jsonValue();
  }

  // Turning off both layers preserves the climb. A cold restore at this
  // step shouldn't even request the files used by the earlier checkpoint.
  await saved(page, 0, 3);
  await button(stage, "Climb +10").click();
  await saved(page, 0, 4);
  await submit(page, "<Climb panorama={false} climber={false} />");
  await saved(page, 0, 5);
  const files = [];
  page.on("request", request => {
    const path = new URL(request.url()).pathname;
    if (path.endsWith(".webp")) files.push(path);
  });
  await page.reload();
  await saved(page, 0, 5);
  await images(stage, 0);
  assert.deepEqual(files, [], "neither painting requested");

  // From one altitude, fork into two live UIs with complementary layers.
  await submit(page, "<Climb climber={false} />");
  await saved(page, 0, 6);
  const panorama = await images(stage, 1);
  assert.deepEqual(files, ["/ascent.webp"]);
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 5, 6);
  await images(stage, 0);
  await submit(page, "<Climb panorama={false} />");
  await saved(page, 2, 6);
  const climber = await images(stage, 1);
  assert.notDeepEqual(panorama, climber);

  // Both images are cached on the page. Each pane still draws only its
  // own selection, including when one pane rewinds and the other climbs.
  await setMapOpen(page, true);
  await replBox(page, "Main").check();
  const main = repl(page, "Main"), fork = repl(page, "Fork 2");
  await button(main, "Latest step on Main").click();
  for (const name of ["Main", "Fork 2"]) await replStep(page, name, 6, 6);
  assert.deepEqual(await images(main, 1), panorama);
  assert.deepEqual(await images(fork, 1), climber);
  await main.getByRole("slider").press("ArrowLeft");
  await replStep(page, "Main", 5, 6);
  await button(fork, "Climb +10").click();
  await replStep(page, "Fork 2", 7, 7);
  assert.deepEqual(await images(fork, 1, 20), climber);
  await images(main, 0);

  // A typo names the bundled option and never becomes a fetch URL.
  await focusRepl(page, "Main");
  await saved(page, 0, 5, 6);
  await button(page, "Latest").click();
  await saved(page, 0, 6);
  await submit(page, '<Climb panorama="/other.webp" />');
  await page.locator("#hint")
    .filter({ hasText: 'data-panorama expects "ascent.webp" or false' })
    .waitFor();
  await saved(page, 0, 6);
  assert.deepEqual(await images(stage, 1), panorama);
  assert.deepEqual(files, ["/ascent.webp", "/climber.webp"]);
}
