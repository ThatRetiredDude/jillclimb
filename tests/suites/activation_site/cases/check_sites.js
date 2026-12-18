function* s(x) {
  yield 1;
  yield* x;
  x + (yield 2);
}
async function f(x) {
  await x;
}
async function* g(x) {
  yield 0;
  x + (await x);
  x + (yield 2);
}
