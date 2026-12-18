function held(x) {
  return () => ++x;
}
function* sequence(x) {
  yield ++x;
  return ++x;
}
async function after(x) {
  await 0;
  return ++x;
}
function start(x) {
  const f = held(x), g = sequence(x), p = after(x);
  return { f, g, p };
}
function local(x) {
  return x * x;
}
const a = start(3), b = start(7);
local(900);
Promise.all([a.p, b.p]).then(v =>
  v[0] === 4 && v[1] === 8 && a.f() === 4 && b.f() === 8
  && a.g.next().value === 4 && b.g.next().value === 8
  && a.g.next().value === 5 && b.g.next().value === 9
);
