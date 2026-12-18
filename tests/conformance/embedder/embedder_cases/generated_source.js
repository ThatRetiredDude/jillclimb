var x = 7;
function f(x) {
  return eval("x") + Function("return x")();
}
if (f(5) !== 12) throw 1;
