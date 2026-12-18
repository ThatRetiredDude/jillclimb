function* g(obj) {
  for (let p in obj) {
    let n = Math.max(...[3, 5], yield p);
    yield* [n, 42n];
  }
}
let source = { a: 1, b: 2 }, a = g(source);
a.next().value === "a";
