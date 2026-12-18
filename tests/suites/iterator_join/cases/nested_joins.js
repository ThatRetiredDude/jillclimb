function join(n) {
  if (n === 0) return "x";
  const item = {
    toString() {
      return join(n - 1);
    },
  };
  return [n, item].values().join("");
}
let ok = false;
try {
  ok = join(32).length === 56;
} catch (e) {}
ok;
