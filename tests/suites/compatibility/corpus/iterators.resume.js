// Normal exhaustion skips return, while a matching row closes both inputs
// in reverse order. A throwing close must not mask a callback exception.
const table = Object.fromEntries(entries);
const groups = Object.groupBy(values, (v, i) => i % 2 ? key : name);
const row = columns.find(([x, y], i) => i === 1 && x + y === 14);
let caught;
try {
  Object.groupBy(broken, () => {
    throw item;
  });
} catch (e) {
  caught = e;
}
let sum = 0;
groups[key].values().forEach((v, i) => {
  sum += v + i;
});
stack.disposeAsync().catch(e => {
  failure = e;
});
stack.disposeAsync().then(() => {
  trace += "r";
});
globalThis.check = () =>
  closed === "RLXD" && trace === "abr" && failure instanceof SuppressedError
  && failure.error === key && failure.suppressed === item;
Object.getPrototypeOf(table) === Object.prototype && table[key] === item
  && table.__proto__ === item && Object.getPrototypeOf(groups) === null
  && groups.__proto__.values().reduce((a, b) => a + b) === 8 && sum === 11
  && groups.__proto__.values().every(v => v % 2)
  && !groups[key].values().some(v => v % 2)
  && groups[key].values().includes(6, 1) && !groups[key].values().includes(4, 1)
  && row[0] === 5 && row[1] === 9 && columns.next().done && caught === item
  && closed === "RLX" && stack.disposed && trace === "a" && !failure;
