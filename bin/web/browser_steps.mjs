import assert from "node:assert/strict";

export function button(page, name) {
  return page.getByRole("button", { name, exact: typeof name === "string" });
}

// A single gesture can commit a field and then activate a button. Waiting
// just for "Saved locally" can match the wrong turn or an optimistic seek.
export async function saved(page, branch, index, total = index) {
  const path = branch ? "Fork " + branch : "Main";
  const here = `${path}, checkpoint ${index} of ${total}`;
  await page.locator(`#scrub[aria-valuetext="${here}"]`).waitFor({ state: "attached" });
  await page.locator("#status.saved").waitFor();
}

export function repl(page, path) {
  return page.getByRole("region", { name: "Saved panes" })
    .getByRole("figure", { name: path, exact: true });
}

export function replBox(page, path) {
  const map = page.getByRole("navigation", { name: "Branches" });
  return map.getByRole("checkbox", { name: `Include ${path} in Tiles`, exact: true });
}

export function differenceJump(page, step, extra = false) {
  const gallery = page.getByRole("region", { name: "Saved panes" });
  const label = extra ? "First extra step" : "First different input";
  return button(gallery, label + " · " + String(step).padStart(2, "0"));
}

export function localDifference(page, path) {
  return repl(page, path).locator(".frame-difference");
}

export async function showsDifferences(page, ...rows) {
  for (const [path, ...expected] of rows) {
    const note = localDifference(page, path);
    await note.waitFor();
    const visible = await note.innerText();
    for (const text of expected)
      assert.ok(visible.includes(text), `${path} should show ${text}, got ${visible}`);
  }
}

export async function focusRepl(page, path) {
  const strip = page.getByRole("navigation", { name: "Show REPL" });
  const toggle = strip.locator('#fork-list-toggle[aria-expanded="false"]');
  if (path !== "Main" && await toggle.isVisible()) await toggle.click();
  const tabs = path === "Main" ? strip : strip.locator("#workspace-tabs");
  await button(tabs, path).click();
}

export async function showTiles(page) {
  await button(page, /^Tiles · /).click();
}

export async function rewindToFirst(page) {
  await page.getByRole("slider", { name: "Branch checkpoint" }).press("Home");
}

export async function setMapOpen(page, open) {
  const toggle = button(page, "Branches");
  if (await toggle.getAttribute("aria-expanded") !== String(open))
    await toggle.click();
}

// Check clipping by every ancestor and the viewport without scrolling
// any target into view. A locator click would scroll before checking.
export async function fullyVisible(targets, name) {
  await targets.first().waitFor();
  const clipped = await targets.evaluateAll((els, name) =>
    new Promise((resolve, reject) => {
      if (!els.length) {
        reject(new Error(name + " disappeared before measurement"));
        return;
      }
      const observer = new IntersectionObserver(entries => {
        observer.disconnect();
        resolve(entries.filter(e => e.intersectionRatio < .9999).map(e => ({
          control: e.target.ariaLabel || e.target.textContent.trim(),
          visiblePercent: 100 * e.intersectionRatio,
        })));
      });
      for (const el of els) observer.observe(el);
    }), name,
  );
  assert.deepEqual(clipped, [], name);
}

// Even oversized guest content must leave the host and mount stationary.
// A scrollable element created by the guest can still scroll inside them.
export async function fixedViewport(stage) {
  const moved = await stage.evaluate(host => {
    for (const el of [host, host.shadowRoot.querySelector("div")]) {
      const before = el.scrollLeft || el.scrollTop;
      el.scrollTo(el.scrollWidth, el.scrollHeight);
      if (before || el.scrollTop || el.scrollLeft) {
        const box = el === host ? "host" : "mount";
        return host.ariaLabel + " " + box + " scrolled";
      }
    }
  });
  assert.equal(moved, undefined, moved);
}

// Intersection alone can't tell if a fixed toolbar covers a button.
export async function reachable(controls, name) {
  await fullyVisible(controls, name);
  const covered = await controls.evaluateAll(els =>
    els.filter(el => {
      const { x, y, width, height } = el.getBoundingClientRect();
      const cx = x + width / 2, cy = y + height / 2;
      const root = el.getRootNode();
      return !el.contains(root.elementFromPoint(cx, cy))
        || (root.host && document.elementFromPoint(cx, cy) !== root.host);
    }).map(el => el.ariaLabel || el.textContent.trim())
  );
  assert.deepEqual(covered, [], name);
}

// A thumb can preview a step before the worker has restored it.
export async function replStep(page, path, step, tip) {
  const card = repl(page, path);
  const slider = card.getByRole("slider", { name: "Checkpoint for " + path });
  await page.waitForFunction(
    ({ rail, step, tip }) =>
      rail.isConnected && rail.ariaDisabled === "false"
      && rail.valueAsNumber === step && (!tip || Number(rail.max) === tip),
    {
      rail: await slider.elementHandle(),
      step,
      tip,
    },
  );
}

export async function submit(page, source) {
  const consolePane = page.locator("#console");
  await consolePane.getByRole("textbox", { name: "JavaScript input" })
    .fill(source);
  await button(consolePane, /^(Run|Fork & run)$/).click();
}

export async function variable(page, name, expected) {
  const row = page.locator("#variables .binding").filter({
    has: page.getByText(name, { exact: true }),
  });
  assert.equal(await row.locator(".value").textContent(), expected, name);
}
