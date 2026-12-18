let before = f;
{
  function f() {
    return 1;
  }
}
before === undefined && f() === 1;
