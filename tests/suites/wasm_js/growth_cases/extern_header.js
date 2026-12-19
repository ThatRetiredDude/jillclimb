const a = {}, b = {};
const first = new WebAssembly.Global({ value: "externref" }, a);
const second = new WebAssembly.Global(
  { value: "externref", mutable: true },
  null,
);
const header = first.value; // The host substitutes the registry length.
second.value = a; // Reuse the existing key.
let refused = false;
try {
  second.value = b;
} catch (reason) {
  refused = reason === null;
}
let readable = false;
try {
  readable = second.value === a;
} catch (reason) {
  if (reason !== null) throw reason;
}
first.value; // Restore the original length before retrying.
if (first.value === b) throw 1; // Reused an issued key.
if (first.value !== a || second.value !== a) throw 2;
if (readable !== (header === 2)) throw 3; // Only the longer header covers key 0.
for (const value of [null, null, undefined, undefined, b, b]) {
  second.value = value;
  if (second.value !== value) throw 4;
}
refused && first.value === a && second.value === b;
