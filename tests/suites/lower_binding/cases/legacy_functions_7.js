let r;
switch (5) {
  case f():
    r = f();
    break;
  default:
    function f() {
      return 5;
    }
}
r === 5 && f === undefined;
