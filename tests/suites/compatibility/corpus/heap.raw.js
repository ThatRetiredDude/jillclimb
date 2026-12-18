// Keep one mapped parameter and sever another before capturing the closure.
function mapped(x, y) {
    const args = arguments;
    delete args[1];
    return {args, read: () => [x, y], bump: () => ++x};
}
const live = mapped(10, 20);

// Suspended helpers have private lists, symbol keys and padding references.
const key = Symbol("row"), item = {}, amount = 2n ** 80n;
const rows = Iterator.zipKeyed({[key]: [item], id: [1, 2]}, {
    mode: "longest", padding: {[key]: amount}
});
const windows = [key, amount, item, 4].values().windows(3);
const row = rows.next().value, window1 = windows.next().value;
window1[1] = null;
const weak = new WeakMap([[item, key]]);
const ref = new WeakRef(item);
const registry = new FinalizationRegistry(() => {});
registry.register(item, amount, key);
registry.register(key, item, key);

// Equal template text at distinct sites must never share a template object.
function tag(strings) { return strings; }
function sites() { return [tag`x\ny`, tag`x\ny`]; }
const templates = sites();
const original = "left\uD800right", part = original.slice(2, 7);
const elapsed = new Temporal.Duration(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);

// Moving the stack transfers all three kinds of registered actions.
let trace = "";
const stack = new DisposableStack();
const resource = {[Symbol.dispose]() { if (this === resource) trace += "u"; }};
stack.use(resource);
stack.adopt(amount, value => { if (value === amount) trace += "a"; });
stack.defer(() => { trace += "d"; });
const moved = stack.move();
resource[Symbol.dispose] = () => { trace += "wrong"; };
row[key] === item && row.id === 1 && stack.disposed && !moved.disposed && trace === "";
