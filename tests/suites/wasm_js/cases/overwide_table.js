const table = new WebAssembly.Table({
  address: "i64",
  element: "externref",
  initial: 1n,
});
table.set(0n, 42);
for (const size of [4294967296n, 9007199254740991n]) {
  try {
    table.grow(size, 9);
    throw 1;
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  try {
    table.set(size, 9);
    throw 2;
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
}
table.grow(1n, 7) === 1n && table.get(0n) === 42 && table.get(1n) === 7;
