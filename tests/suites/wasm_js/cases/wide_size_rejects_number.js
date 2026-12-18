let calls = 0, rejected = false;
const m = new WebAssembly.Memory({ address: "i64", initial: 0n });
legacy.valueOf = () => {
  calls++;
  return 0;
};
try {
  m.grow(legacy);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && calls === 1;
