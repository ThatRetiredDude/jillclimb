const table = new WebAssembly.Table({ element: "externref", initial: 2 });
const token = {};
table.set(0, token);
table.set(1, null);
const count = new WebAssembly.Global({ value: "i32" }, 42);
