const table = new WebAssembly.Table({ element: "externref", initial: 1 }, null);
const cell = new WebAssembly.Global(
  { value: "externref", mutable: true },
  null,
);
