// Create collection pressure while the fill operand is on the native stack.
const other = new WebAssembly.Table({
  element: "externref",
  get initial() {
    let garbage;
    for (let n = 0; n < 10000; n++) garbage = { n };
    return 2;
  },
}, make());
const resumed = parked.next();
if (!resumed.done || resumed.value !== make() || other.get(1) !== make()) {
  throw new Error("lost suspended table reference");
}
other.get(0);
