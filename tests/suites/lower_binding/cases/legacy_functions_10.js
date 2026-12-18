function g() {
  let r = 9;
  {
    function f() {
      return r;
    }
  }
  return f;
}
g()() === 9;
