// Numeric success must not alias the first table definition, even on retry.
const make = () =>
  new WebAssembly.Table({ element: "externref", initial: 2 }, null);
let first;
try {
  first = make().length;
} catch (error) {
  if (error !== null) throw error;
}
const second = make().length;
first === undefined && table.length === 1 && second === 2;
