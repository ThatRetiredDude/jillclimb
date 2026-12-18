function f() {
  return () => arguments[1];
}
f(8, 3)();
