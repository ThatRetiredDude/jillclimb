const t = new WebAssembly.Table({
  address: "i64",
  element: "externref",
  initial: 1n,
});
let calls = 0, rejected = false;
legacy.valueOf = () => {
  calls++;
  return 0n;
};
try {
  t.set({
    [Symbol.toPrimitive]() {
      return legacy;
    },
  }, 1);
} catch (e) {
  rejected = e instanceof TypeError;
}
t.set({
  valueOf() {
    return legacy;
  },
  toString() {
    return "0";
  },
}, 2);
rejected && calls === 0 && t.get(0n) === 2;
