const first = {}, second = {};
try {
  new WebAssembly.Global({ value: "externref" }, first);
  throw 1;
} catch (error) {
  if (error !== null) throw error;
}
const b = new WebAssembly.Global({ value: "externref" }, second);
b.value === second;
