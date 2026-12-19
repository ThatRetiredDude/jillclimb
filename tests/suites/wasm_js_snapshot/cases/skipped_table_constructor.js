// Only the successful retry may intern a value or initialize a table.
let rejected = false;
try {
  new WebAssembly.Table({ element: "externref", initial: 1 }, {});
} catch (error) {
  rejected = error === null;
}
const token = {};
const retry = new WebAssembly.Table(
  { element: "externref", initial: 1 },
  token,
);
table.get(0) === null && retry.get(0) === token && rejected;
