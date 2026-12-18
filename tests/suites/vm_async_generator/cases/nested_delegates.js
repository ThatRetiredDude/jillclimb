var n = 0;
async function* f(x) {
  if (x === 0) yield 42;
  else yield* f(x - 1);
}
var it = f(256);
it.next().then(r => n = r.value);
