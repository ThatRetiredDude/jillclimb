function f(x = 1, get = () => x) {
  eval("var x=7");
  return x + get();
}
f() === 8;
