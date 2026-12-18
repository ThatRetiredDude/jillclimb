function f(x) {
  eval("var x=3");
  return arguments[0];
}
f(1) === 3;
