function f() {
  return eval("42; try { throw 7 } catch (x) {}");
}
f();
