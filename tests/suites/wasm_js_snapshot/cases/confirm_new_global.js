const descriptor = { value: "externref", mutable: true };
let rejected = false;
try {
  new WebAssembly.Global(descriptor, {}).value = 123;
} catch (error) {
  rejected = error === null;
}
const token = {};
// Conversion can allocate the ordinal the outer constructor would have used.
let retry;
const outer = new WebAssembly.Global(
  { value: "i32" },
  {
    valueOf() {
      retry = new WebAssembly.Global(descriptor, token);
      return 42;
    },
  },
);
rejected && cell.value === null && retry.value === token && outer.value === 42;
