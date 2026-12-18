let x = 7;
function f(x) {
  return $262.evalScript("let y = x; y");
}
if (f(9) !== 7 || y !== 7) throw 1;
