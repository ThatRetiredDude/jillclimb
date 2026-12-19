const ref = {};
const table = new WebAssembly.Table({ element: "externref", initial: 1 }, ref);
let refused = false;
let coerced = false;
const index = {
  valueOf() {
    coerced = true;
    return 0;
  },
};
try {
  table.get(index);
} catch (error) {
  refused = error === null;
}
refused && !coerced && table.get(0) === ref;
