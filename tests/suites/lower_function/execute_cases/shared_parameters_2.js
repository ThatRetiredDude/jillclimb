function f({ x }, ...args) {
  var x;
  return x + args[0];
}
f({ x: 1 }, 4);
