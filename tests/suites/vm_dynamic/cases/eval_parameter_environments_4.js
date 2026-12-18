function f(x = 1) {
  eval("var x=3");
  return arguments[0];
}
f(2) === 2;
