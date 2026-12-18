function f() {
  eval("var x=7");
  return x === 7 && delete x;
}
f();
