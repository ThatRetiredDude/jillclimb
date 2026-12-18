function* make() {
  return class {
    [yield 3] = 5;
  };
}
var g = make(), key = g.next(), finish = g.next("x");
key.value === 3 && !key.done && finish.done && new finish.value().x === 5;
