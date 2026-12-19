import assert from "node:assert/strict";

export function button(page, name) {
  return page.getByRole("button", { name, exact: typeof name === "string" });
}

// A single gesture can commit a field and then activate a button. Waiting
// just for "Saved locally" can match the wrong turn or an optimistic seek.
export async function saved(page, branch, index, total = index) {
  const path = branch ? "Fork " + branch : "Main";
  await button(page, `Branches: ${path}, checkpoint ${index} of ${total}`)
    .waitFor();
  await page.locator("#status.saved").waitFor();
}

export async function submit(page, source) {
  await page.getByRole("textbox", { name: "JavaScript input" }).fill(source);
  await button(page, "Run").click();
}

export async function variable(page, name, expected) {
  const row = page.locator("#variables .binding").filter({
    has: page.getByText(name, { exact: true }),
  });
  assert.equal(await row.locator(".value").textContent(), expected, name);
}
