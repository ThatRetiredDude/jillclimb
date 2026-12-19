// Exercise the published transform and engine, not a second JSX implementation.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const asset = name => pathToFileURL(resolve(process.argv[2], name));
const { default: init, Session } = await import(asset("engine.js"));
const { transform } = await import(asset("jsx.js"));
const { pack, unpack } = await import(asset("checkpoint.js"));
const { atlas } = await import(asset("atlas.js"));
await init({ module_or_path: readFileSync(asset("engine_bg.wasm")) });

function run(session, source) {
  const output = JSON.parse(session.run(transform(source)));
  assert.equal(output.diagnostic, null, source);
  assert.equal(output.unhandled, false, source);
  return output.log;
}
const view = session => JSON.parse(session.view());
const variable = (session, name) =>
  JSON.parse(session.variables()).items.find(item => item.name === name);

// JSX syntax never changes the meaning of comparisons, strings or regexes.
const js = "1 < 2 && /<title>/.test(\"<title>\")";
assert.equal(transform(js), js);
assert.throws(() => transform("<row></column>"), SyntaxError);

// The Climb trail and its global in Variables move together on every seek.
function checkClimb(session, altitude) {
  assert.equal(view(session).children[0].value, altitude);
  assert.equal(variable(session, "altitude").value, String(altitude));
}
const html = readFileSync(asset("index.html"), "utf8");
const decode = code =>
  code.replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&amp;", "&");
const example = html.split("<template id=\"example\">")[1];
const [blank, climb] = [...example.matchAll(/<code>([^<]+)<\/code>/g)]
  .map(([, code]) => decode(code));
const main = new Session();
run(main, blank);
const first = main.save();
run(main, climb);
checkClimb(main, 40);
const base = main.save();
run(main, "ui.click(0)");
checkClimb(main, 50);

// Only byte-identical ranges may be shared with the first checkpoint.
const image = main.save();
const turn = pack(image, first);
assert.ok(turn.snapshot.size < image.length / 2);
assert.deepEqual(await unpack(turn, first), image);
assert.deepEqual(await unpack(pack(first)), first);
await assert.rejects(unpack(turn));
await assert.rejects(unpack({ ...turn, shared: -1 }, first));
const earlier = Session.restore(base);
checkClimb(earlier, 40);
earlier.free();
const fork = Session.restore(await unpack(turn, first));
checkClimb(fork, 50);
run(fork, "ui.click(1)");
checkClimb(fork, 40);
checkClimb(main, 50);
fork.free();

// Atlas has its own history cursor, independent of the host timeline.
function checkHistory(session, stops, cursor) {
  const nav = view(session).children[0].children;
  assert.equal(nav[1].props.disabled, cursor === 0);
  assert.equal(nav[2].props.disabled, cursor === stops.length - 1);
  assert.equal(variable(session, "place").value, stops[cursor]);
  const { fields } = variable(session, "journey");
  assert.deepEqual(fields.map(field => field.value), stops);
}
function checkStop(session, note, pinned) {
  const [, pane] = view(session).children;
  const [, field, pin] = pane.children[1].children;
  assert.equal(field.children[1].props.value, note);
  assert.equal(pin.props["aria-pressed"], pinned);
}
// Revisiting a place remounts its controls, not its saved content.
const atlasView = session =>
  JSON.parse(
    session.view(),
    (key, value) => key === "instance" ? undefined : value,
  );
const map = Session.restore(first);
run(map, atlas);
checkHistory(map, ["World"], 0);
run(map, "ui.click(3)"); // Alpine
run(map, "ui.click(3)"); // Sunrise Pass
run(map, "ui.click(5)"); // Pin stop
run(map, "ui.change(4, \"Windy\", false)");
checkStop(map, "Windy", true);
const pass = atlasView(map);
run(map, "ui.click(1)"); // Back to Alpine
const crossroads = map.save();
const route = ["World", "Alpine", "Sunrise Pass"];
const restored = Session.restore(crossroads);
checkHistory(restored, route, 1);
run(restored, "ui.click(2)"); // Forward restores both pin and note.
checkHistory(restored, route, 2);
assert.deepEqual(atlasView(restored), pass);

// A fork replaces only its own forward entries, not saved field notes.
const detour = Session.restore(crossroads);
run(detour, "ui.click(4)"); // Glacier Lake
checkHistory(detour, ["World", "Alpine", "Glacier Lake"], 2);
checkStop(detour, "", false);
checkHistory(restored, route, 2);
run(detour, "ui.click(1)");
run(detour, "ui.click(3)"); // Revisit Sunrise Pass via a new entry.
assert.deepEqual(atlasView(detour), pass);
map.free();
restored.free();
detour.free();

// Bare JSX mounts nested components. Each owns its state and effects;
// restoring a branch must not repeat a mount or affect the other branch.
const scores = `
  function Score({name}) {
    const [n, set] = React.useState(0);
    React.useEffect(() => console.log(name, n), [n]);
    return <button onClick={() => set(n + 1)}>{name}: {n}</button>;
  }
  <>{["A", "B"].map(name => <Score key={name} {...{name}} />)}</>
`;
assert.equal(run(main, scores), "A 0\nB 0\n");
const other = Session.restore(main.save());
assert.equal(run(main, "ui.click(0)"), "A 1\n");
assert.equal(run(other, "ui.click(1)"), "B 1\n");
const labels = session =>
  view(session).children.map(node => node.children.join(""));
assert.deepEqual(labels(main), ["A: 1", "B: 0"]);
assert.deepEqual(labels(other), ["A: 0", "B: 1"]);

// Fork the actual example at Dawn. Both its styles and its handlers have to
// follow the selected checkpoint, without rebuilding the component.
const postcard = decode(
  html.split("<code id=\"postcard\">")[1].split("</code>")[0],
);
run(main, postcard);
const dawn = main.save();
const dusk = Session.restore(dawn);
run(main, "ui.click(1)");
run(dusk, "ui.click(2)");
function checkPostcard(session, place, color) {
  const { type, children, props } = view(session);
  assert.equal(type, "section");
  assert.ok(props.style.background.includes(color));
  assert.equal(props.style.borderRadius, 12);
  assert.deepEqual(children[0].children, [place]);
  const selected = children[1].children.filter(item =>
    item.props["aria-pressed"]
  );
  assert.deepEqual(selected.map(item => item.children), [[place]]);
}
checkPostcard(main, "Lagoon", "#91e2de");
checkPostcard(dusk, "Dusk", "#ec9fa7");
const rewind = Session.restore(dawn);
checkPostcard(rewind, "Dawn", "#ffc182");
const forward = Session.restore(main.save());
checkPostcard(forward, "Lagoon", "#91e2de");
run(forward, "ui.click(2)");
assert.deepEqual(view(forward), view(dusk));

// Editing the component in the REPL changes this branch, not its sibling.
run(forward, postcard.replaceAll("Dawn", "Noon"));
checkPostcard(forward, "Noon", "#ffc182");
checkPostcard(dusk, "Dusk", "#ec9fa7");

// Committed form values and nested button content are data, not code.
run(
  rewind,
  `
  function Card() {
    const [name, set] = React.useState("June");
    return <article id="stage">
      <input value={name} onChange={e => set(e.target.value)} />
      <button disabled={name === ""}><strong>{name}</strong></button>
    </article>;
  }
  <Card />
`,
);
const text = "\"); ui.render(null); // <b>";
run(rewind, "ui.change(0, " + JSON.stringify(text) + ", false)");
const card = Session.restore(rewind.save());
assert.equal(view(card).children[0].props.value, text);
assert.deepEqual(view(card).children[1].children[0].children, [text]);
run(card, "ui.change(0, \"\", false)");
assert.equal(view(card).children[1].props.disabled, true);

// Uncontrolled edits survive even when onChange only logs, or is absent.
const fields = Session.restore(first);
run(
  fields,
  `
  var fieldLog = "", checkedLog = false;
  function Fields({order}) {
    return <section>
      {order.map(id =>
        <input key={id} onChange={e => { fieldLog = e.target.value }} />
      )}
      <input type="checkbox" onChange={e => { checkedLog = e.target.checked }} />
      <textarea />
      <select><option>red</option><option>blue</option></select>
    </section>;
  }
  <Fields order={["a", "b"]} />
`,
);
function change(session, index, value, checked = false) {
  const { onChange } = view(session).children[index];
  assert.ok(Number.isSafeInteger(onChange));
  run(session, `ui.change(${onChange}, ${JSON.stringify(value)}, ${checked})`);
}
function values(session) {
  const [a, b, box, note, color] = view(session).children.map(n => n.props);
  return [a.value ?? "", b.value ?? "", box.checked, note.value, color.value];
}
change(fields, 0, "xyz");
assert.equal(values(fields)[0], "xyz");
change(fields, 2, "on", true);
assert.equal(values(fields)[2], true);
change(fields, 3, "hello");
change(fields, 4, "blue");
const edits = ["xyz", "", true, "hello", "blue"];
assert.deepEqual(values(fields), edits);
const copy = Session.restore(fields.save());
assert.deepEqual(values(copy), edits);
assert.equal(variable(copy, "fieldLog").value, "xyz");
assert.equal(variable(copy, "checkedLog").value, "true");

// A keyed move keeps the edit; mounting a new key in its place resets it.
const instances = session => view(session).children.map(n => n.instance);
const ids = instances(fields);
assert.ok(ids.every(id => Number.isSafeInteger(id) && id > 0));
assert.equal(new Set(ids).size, ids.length);
run(copy, "<Fields order={['b', 'a']} />");
assert.deepEqual(instances(copy), [ids[1], ids[0], ...ids.slice(2)]);
assert.deepEqual(values(copy), ["", "xyz", true, "hello", "blue"]);
change(copy, 1, "Grace");
change(copy, 2, "on", false);
assert.deepEqual(values(copy), ["", "Grace", false, "hello", "blue"]);
assert.equal(variable(copy, "fieldLog").value, "Grace");
assert.equal(variable(copy, "checkedLog").value, "false");
run(copy, "<Fields order={['b', 'c']} />");
assert.ok(!ids.includes(instances(copy)[1]));
assert.deepEqual(values(copy), ["", "", false, "hello", "blue"]);
assert.deepEqual(values(fields), edits);
// A radio group saves one selection. Controlled props remain authoritative.
run(
  copy,
  `<div>
  <input type="radio" name="r" value="a" />
  <input type="radio" name="r" value="b" />
  <input type="checkbox" checked={false} onChange={() => {}} />
</div>`,
);
change(copy, 1, "b", true);
change(copy, 0, "a", true);
change(copy, 2, "on", true);
assert.deepEqual(view(copy).children.map(n => n.props.checked), [
  true,
  false,
  false,
]);
copy.free();
fields.free();

// A single child click bubbles in guest order. Stopping it on a restored
// branch must not suppress the parent's handler on the original branch.
const events = Session.restore(first);
run(
  events,
  `
  var eventLog = "";
  <div onClick={() => eventLog += "P"}>
    <button onClick={() => eventLog += "C"}>Bubble</button>
    <button onClick={e => {
      eventLog += "S";
      e.stopPropagation();
    }}>Stop</button>
  </div>
`,
);
function clickChild(session, index) {
  const { onClick } = view(session).children[index];
  run(session, `ui.click(${onClick})`);
  return variable(session, "eventLog").value;
}
assert.equal(clickChild(events, 0), "CP");
const stopped = Session.restore(events.save());
assert.equal(clickChild(stopped, 1), "CPS");
assert.equal(clickChild(events, 0), "CPCP");
assert.equal(clickChild(stopped, 0), "CPSCP");
// Updates from both handlers batch into one render and one effect.
run(
  events,
  `
  function Clicks() {
    const [log, set] = React.useState("");
    React.useEffect(() => console.log(log), [log]);
    return <div onClick={() => set(s => s + "P")}>
      <button onClick={() => set(s => s + "C")}>{log}</button>
    </div>;
  }
  <Clicks />
`,
);
assert.equal(run(events, "ui.click(1)"), "CP\n");
assert.deepEqual(view(events).children[0].children, ["CP"]);

// A field edit can swap two identical buttons while a click is pending.
// The mounted button moves with its key, but its action index changes.
run(
  events,
  `
  function Rows({order}) {
    return <article onClick={() => {}}>
      {order.map(id =>
        <button key={id} onClick={() => console.log(id)}>Choose</button>
      )}
    </article>;
  }
  <Rows order={["a", "b"]} />
`,
);
const article = view(events);
const [a, b] = article.children;
assert.ok(article.instance > 0 && a.instance > 0 && b.instance > 0);
assert.notEqual(a.instance, b.instance);
run(events, "<Rows order={['b', 'a']} />");
assert.equal(view(events).instance, article.instance);
assert.deepEqual(instances(events), [b.instance, a.instance]);
const moved = view(events).children[1];
assert.notEqual(moved.onClick, a.onClick);
assert.equal(run(events, `ui.click(${moved.onClick})`), "a\n");
events.free();
stopped.free();

// Reject active content in the guest and revalidate forged JSON before
// creating a single browser node. Neither path needs a DOM to reject it.
const { drawWindow } = await import(asset("dom.js"));
for (const instance of [0, -1, 1.5, "1", Number.MAX_SAFE_INTEGER + 1]) {
  assert.throws(
    () => drawWindow(JSON.stringify({ type: "button", instance })),
    /invalid window instance/,
  );
}
for (const [type, props] of [
  ["script", {}],
  ["iframe", {}],
  ["a", { href: "javascript:void(0)" }],
  ["button", { onclick: "run()" }],
  ["button", { onClickCapture: "run()" }],
  ["button", { "data-window-instance": 1 }],
  ["p", { dangerouslySetInnerHTML: { __html: "x" } }],
  ["input", { type: "file" }],
  ["input", { defaultValue: "June" }],
  ["input", { type: "checkbox", defaultChecked: true }],
  ["div", { style: "color:red" }],
  ["header", { style: { background: "image-set(\"x\" 1x)" } }],
  ["div", { style: { background: "url(\"x\")" } }],
  ["div", { style: { background: "u\\72l(\"x\")" } }],
]) {
  const session = Session.restore(dawn);
  const source = "ui.render(React.createElement(" + JSON.stringify(type) + ", "
    + JSON.stringify(props) + "))";
  assert.throws(() => session.run(source), /window render failed/);
  assert.throws(
    () => drawWindow(JSON.stringify({ type, props })),
    /unsupported|expected/,
  );
  session.free();
}
