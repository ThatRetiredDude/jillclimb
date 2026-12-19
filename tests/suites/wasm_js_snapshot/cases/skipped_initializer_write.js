// The first missing cell must fail the constructor without retaining its key.
let skipped = false;
try {
  new WebAssembly.Table({ element: "externref", initial: 2 }, {});
} catch (error) {
  skipped = error === null;
}
const token = {};
const retry = new WebAssembly.Table(
  { element: "externref", initial: 2 },
  token,
);
skipped && retry.get(0) === token && retry.get(1) === token;
