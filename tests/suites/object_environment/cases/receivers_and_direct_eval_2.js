function test() {
  let x = 1, o = { x: 4, eval };
  with (o) eval("x+=3");
  return x === 1 && o.x === 7;
}
test();
