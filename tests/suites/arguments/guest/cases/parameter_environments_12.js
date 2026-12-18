function f(x) {
  function x() {}
  return arguments[0] === x ? 1 : 0;
}
f(1);
