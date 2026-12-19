const one = { element: "externref", initial: 1 };
const table = new WebAssembly.Table(one, null);
const zero = new WebAssembly.Table({ element: "externref", initial: 0 }, {});
let invalid = false, denied = false;
try {
  new WebAssembly.Table({ element: "anyfunc", initial: 0 }, {});
} catch (e) {
  invalid = e instanceof TypeError;
}
try {
  new WebAssembly.Table(one, {});
} catch (e) {
  denied = e instanceof RangeError;
}
const token = {};
table.set(0, token);
invalid && denied && zero.length === 0 && table.get(0) === token;
