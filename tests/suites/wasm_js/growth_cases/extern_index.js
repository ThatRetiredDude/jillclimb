// A stale reverse index must not substitute a different admitted object.
const a = {}, b = {};
const left = new WebAssembly.Global({ value: "externref" }, a);
const right = new WebAssembly.Global({ value: "externref" }, b);
const dest = new WebAssembly.Global(
  { value: "externref", mutable: true },
  null,
);
left.value; // The host redirects the reverse index for a.
let refused = false;
try {
  dest.value = a;
} catch (reason) {
  refused = reason === null;
}
const before = dest.value;
left.value; // Repair the reverse index before retry.
dest.value = a;
if (before === b) throw 1; // A valid ordinal can still name the wrong object.
refused && before === null && dest.value === left.value && right.value === b;
