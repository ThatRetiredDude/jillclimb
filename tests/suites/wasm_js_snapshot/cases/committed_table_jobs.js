// A nested write cannot reuse the outer write's external reference.
const table = new WebAssembly.Table({ element: "externref", initial: 2 }, null);
const first = {};
const second = {};
Promise.resolve().then(() => table.set(1, second));
table.set(0, first);
table.set(1, second);
table.get(0) === first && table.get(1) === second;
