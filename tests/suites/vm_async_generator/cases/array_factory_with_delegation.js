async function* g() {
  yield* [Promise.resolve(3), 4];
}
let value = 0;
Array.fromAsync(g(), async x => x + await 1)
  .then(a => value = a.length === 2 && a[0] * 10 + a[1]);
