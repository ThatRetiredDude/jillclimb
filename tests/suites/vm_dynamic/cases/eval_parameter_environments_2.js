function f(x = eval("var q=3;q"), get = () => q) {
  var q = 5;
  return x + get() + q;
}
f() === 11;
