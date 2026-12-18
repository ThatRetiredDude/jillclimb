let r;
{
  r = f();
  function f() {
    return 1;
  }
  function f() {
    return 2;
  }
}
r === 2 && f() === 2;
