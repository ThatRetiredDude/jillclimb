import assert from "node:assert/strict";
import {
  button,
  rewindToFirst,
  saved,
  submit,
  variable,
} from "./browser_steps.mjs";

export async function repeatedClick(page) {
  // Neither click on a stable button can disappear while a save is pending.
  await button(page, "Climb +10").dblclick();
  await saved(page, 0, 4);
  await variable(page, "altitude", "60");
  await button(page, "Previous checkpoint").click();
  await saved(page, 0, 3, 4);
  await variable(page, "altitude", "50");
  await button(page, "Next checkpoint").click();
  await saved(page, 0, 4);
  await variable(page, "altitude", "60");
  // Alternate directions so the trail never hits its limits. Check the
  // intermediate values too, so two dropped clicks can't cancel out.
  for (let i = 1; i < 12; i++) {
    await button(page, i % 2 ? "Descend −10" : "Climb +10").dblclick();
    await saved(page, 0, 4 + 2 * i);
    await variable(page, "altitude", i % 2 ? "40" : "60");
  }
}

export async function shiftedAction(page) {
  // Adding an earlier handler changes the action number, not the button.
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(
    page,
    `
    function Counter() {
      const [count, set] = React.useState(0);
      return <div>
        {count > 0 && <button hidden onClick={() => set(0)}>Reset</button>}
        <button key="add" onClick={() => set(count + 1)}>Add</button>
        <output>{count}</output>
      </div>;
    }
    <Counter />
  `,
  );
  await saved(page, 1, 2);
  await button(page, "Add").dblclick();
  await saved(page, 1, 4);
  await page.reload();
  await saved(page, 1, 4);
  assert.equal(await page.locator("#stage output").innerText(), "2");
}

export async function clickTargets(page) {
  // Delegated clicks identify the hit element, even across an edit and reload.
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(
    page,
    `
    var hit = "";
    function Choices() {
      const [order, set] = React.useState("AB");
      return <section>
        <input aria-label="Order" value={order}
          onChange={e => set(e.target.value)} />
        <div id="row" onClick={e => hit += e.target.id + "/" + e.currentTarget.id + " "}>
          {order.split("").map(id => <button key={id} id={id}>{id}</button>)}
          <input id="name" aria-label="Name" />
        </div>
      </section>;
    }
    <Choices />
  `,
  );
  await saved(page, 1, 2);
  await page.getByRole("textbox", { name: "Order" }).fill("BA");
  await button(page, "A").click();
  await saved(page, 1, 4);
  await variable(page, "hit", "\"A/row \"");
  await page.reload();
  await saved(page, 1, 4);
  await button(page, "B").click();
  await saved(page, 1, 5);
  await variable(page, "hit", "\"A/row B/row \"");
  // A change listener must not consume a click or steal the field's focus.
  await page.getByRole("textbox", { name: "Name" }).click();
  await saved(page, 1, 6);
  await variable(page, "hit", "\"A/row B/row name/row \"");
  await page.keyboard.type("Ada");
  // Moving the caret runs the click handler but doesn't commit the draft.
  const name = page.getByRole("textbox", { name: "Name" });
  await name.click();
  await saved(page, 1, 7);
  assert.equal(await name.inputValue(), "Ada");
  await page.keyboard.press("Tab");
  await saved(page, 1, 8);
  await page.reload();
  await saved(page, 1, 8);
  assert.equal(await name.inputValue(), "Ada");
}

export async function toggleClicks(page) {
  // A label and its control produce one click path. Only a new selection
  // also changes the field, in that same checkpoint.
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(
    page,
    `
    var events = "";
    <div onClick={e => events += e.target.id}>
      <label><input id="a" type="radio" name="r"
        onClick={e => events += e.target.checked ? "A" : "!"} />One</label>
      <label><input id="b" type="radio" name="r"
        onChange={() => events += "B"} />Two</label>
    </div>
  `,
  );
  await saved(page, 1, 2);
  const one = page.getByRole("radio", { name: "One" });
  await one.click();
  await saved(page, 1, 3);
  await one.click();
  await saved(page, 1, 4);
  await variable(page, "events", "\"AaAa\"");
  const two = page.locator("#stage").getByText("Two", { exact: true });
  await two.click();
  await saved(page, 1, 5);
  await two.click();
  await saved(page, 1, 6);
  await variable(page, "events", "\"AaAabBb\"");
  assert.equal(await one.isChecked(), false);
}

export async function gestures(page) {
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(
    page,
    `
    var fieldLog = "", checkedLog = false, eventLog = "", savedName = "";
    function Contact() {
      const [name, setName] = React.useState("");
      return <section>
        <input aria-label="Name" onChange={e => {
          fieldLog = e.target.value;
          setName(fieldLog);
        }} />
        <input aria-label="City" />
        <input type="checkbox" aria-label="Notify"
          onChange={e => { checkedLog = e.target.checked }} />
        <button onClick={() => { savedName = name }}>Save {name}</button>
        <div onClick={() => eventLog += "P"}>
          <button onClick={() => eventLog += "C"}>Bubble</button>
          <button onClick={e => {
            eventLog += "S";
            e.stopPropagation();
          }}>Child only</button>
        </div>
      </section>;
    }
    <Contact />
  `,
  );
  await saved(page, 1, 2);
  const name = page.getByRole("textbox", { name: "Name" });
  const city = page.getByRole("textbox", { name: "City" });
  const notify = page.getByRole("checkbox", { name: "Notify" });

  // Type without refocusing: Tab and Shift+Tab must survive the redraw.
  await name.fill("xyz");
  await page.keyboard.press("Tab");
  await saved(page, 1, 3);
  await variable(page, "fieldLog", "\"xyz\"");
  assert.equal(await name.inputValue(), "xyz");
  await page.keyboard.type("Paris");
  assert.equal(await city.inputValue(), "Paris");
  await page.keyboard.press("Shift+Tab");
  await saved(page, 1, 4);
  assert.equal(await city.inputValue(), "Paris");
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.type("xyz!");
  assert.equal(await name.inputValue(), "xyz!");

  // The edit commits first, then the checkbox. Both are uncontrolled.
  await notify.click();
  await saved(page, 1, 6);
  await variable(page, "checkedLog", "true");
  assert.equal(await notify.isChecked(), true);
  await button(page, "Previous checkpoint").click();
  await saved(page, 1, 5, 6);
  assert.equal(await name.inputValue(), "xyz!");
  assert.equal(await notify.isChecked(), false);
  await button(page, "Next checkpoint").click();
  await saved(page, 1, 6);
  assert.equal(await notify.isChecked(), true);
  await notify.click();
  await saved(page, 1, 7);
  assert.equal(await notify.isChecked(), false);
  await variable(page, "checkedLog", "false");

  // The same button has a new label and closure after the edit commits.
  await name.fill("June");
  await button(page, "Save xyz!").click();
  await saved(page, 1, 9);
  await variable(page, "savedName", "\"June\"");

  // A field commit must not turn the user's Run gesture into Stop.
  await page.getByRole("textbox", { name: "JavaScript input" }).fill(
    "var captured = fieldLog",
  );
  await name.fill("Ada");
  await button(page, "Run").click();
  await saved(page, 1, 11);
  await variable(page, "captured", "\"Ada\"");

  // Each gesture runs one guest event path in one checkpoint.
  await button(page, "Bubble").click();
  await saved(page, 1, 12);
  await variable(page, "eventLog", "\"CP\"");
  await button(page, "Child only").click();
  await saved(page, 1, 13);
  await variable(page, "eventLog", "\"CPS\"");
}

export async function keyedButtons(page) {
  // Identical buttons move with their keys. A replacement must not inherit
  // a click intended for the button the edit removed.
  await rewindToFirst(page);
  await saved(page, 0, 1, 2);
  await submit(
    page,
    `
    var picked = "";
    function Choices() {
      const [order, setOrder] = React.useState("AB");
      return <div>
        <input aria-label="Order" value={order}
          onChange={e => setOrder(e.target.value)} />
        {order.split("").map(id =>
          <button key={id} onClick={() => picked += id}>Choose</button>
        )}
      </div>;
    }
    <Choices />
  `,
  );
  await saved(page, 1, 2);
  const order = page.getByRole("textbox", { name: "Order" });
  const first = button(page, "Choose").first();
  await order.fill("BA");
  await first.click();
  await saved(page, 1, 4);
  await variable(page, "picked", "\"A\"");
  await order.fill("CA");
  await first.click();
  await saved(page, 1, 5);
  assert.equal(await order.inputValue(), "CA");
  await variable(page, "picked", "\"A\"");
  await first.click();
  await saved(page, 1, 6);
  await variable(page, "picked", "\"AC\"");
}
