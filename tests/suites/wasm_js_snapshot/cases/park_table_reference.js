// Keep the same externref in a Wasm table and a suspended generator.
const table = new WebAssembly.Table({ element: "externref", initial: 1 }, {});
function make() {
  return table.get(0);
}
function* park(value) {
  yield;
  return value;
}
const parked = park(make());
parked.next();
