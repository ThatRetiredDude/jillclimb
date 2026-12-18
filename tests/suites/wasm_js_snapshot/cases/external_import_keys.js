// Moved wrappers keep their brand. A fresh lookalike has none.
const fake = Object.create(W.Global.prototype);
try {
  fake.valueOf();
  throw 2;
} catch (error) {
  if (!(error instanceof TypeError)) throw error;
}
if (inside.x.value !== x || outside.y.value !== y) throw 3;

// Reimporting each value must reuse its original Wasm reference key.
for (const [left, right] of [[x, y], [text, symbol], [big, x]]) {
  const again = make({ x: left, y: right });
  if (again.x.value !== left || again.y.value !== right) throw 4;
}
true;
