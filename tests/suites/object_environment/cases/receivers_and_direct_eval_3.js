function test() {
  var x = 3;
  let o = { x: 2 };
  with (o) var x = 1;
  return x === 3 && o.x === 1;
}
test();
