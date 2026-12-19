const table = new WebAssembly.Table({
  address: "i64",
  element: "externref",
  initial: 1n,
});
let refused = false;
try {
  table.length;
} catch (error) {
  refused = error === null;
}
refused && table.length === 1n;
