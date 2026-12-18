const t = new WebAssembly.Table({
  address: "i64",
  element: "externref",
  initial: 1n,
});
t.get({
  valueOf: legacy,
  toString() {
    return "0";
  },
});
