function* g(x) {
  let sum = 0;
  for (let key in x) sum += yield x[key];
  return sum;
}
for (let i = 0; i < 16; ++i) {
  g({ a: i }).next();
  new Promise(() => {}).then(() => i);
}
let live = g({ a: 21 });
let total = 0;
let task = (async () => {
  total = await Promise.resolve(42);
})();
live.next().value;
