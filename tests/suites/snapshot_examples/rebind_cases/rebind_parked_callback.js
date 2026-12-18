function* g(f) {
  try {
    return f(yield 0);
  } catch (e) {
    return 99;
  }
}
let it = g(record);
it.next();
Promise.resolve(3).then(x => it.next(x).value).then(record);
record;
