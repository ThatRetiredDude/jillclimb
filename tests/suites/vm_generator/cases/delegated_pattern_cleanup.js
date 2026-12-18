var n = 0;
function* a() {
  try {
    yield undefined;
  } finally {
    n = n * 10 + 1;
  }
}
function* b() {
  try {
    yield a();
  } finally {
    n = n * 10 + 2;
  }
}
function* inner() {
  yield 4;
}
function* f() {
  try {
    let [[x = yield* inner()]] = b();
  } finally {
    n = n * 10 + 3;
  }
}
var g = f(), a1 = g.next(), a2 = g.return(20);
a1.value === 4 && a2.value === 20 && a2.done && n === 123;
