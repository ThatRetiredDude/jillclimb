function f() {
  eval("eval('var x=1')");
  return x === 1;
}
f();
