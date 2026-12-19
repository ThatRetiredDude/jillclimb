// A table write that cannot add an element must retain no reference keys.
const entries = new WebAssembly.Table({
  element: "externref",
  initial: 2,
  maximum: 3,
}, null);
const first = {};
const second = {};
let lost = false;
try {
  entries.set(0, first);
} catch (e) {
  if (e !== null) throw e;
  lost = true;
}
entries.set(1, 42);
for (const value of [first, {}, 42, 1, 2]) {
  if (entries.grow(0, value) !== 2) throw new Error("unexpected size");
  try {
    entries.grow(2, value);
    throw new Error("missing growth refusal");
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  try {
    entries.set(2, value);
    throw new Error("missing bounds error");
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
}
if (entries.grow(1, second) !== 2) throw new Error("missing table growth");
// The 64-bit index may exceed the bridge or host range. Even a wrapped
// i31 must be dropped on refusal.
const wide = new WebAssembly.Table({
  address: "i64",
  element: "externref",
  initial: 0n,
}, null);
for (const op of ["set", "grow"]) {
  try {
    wide[op](9007199254740992n, 3);
    throw new Error("missing wide refusal");
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
}
lost;
