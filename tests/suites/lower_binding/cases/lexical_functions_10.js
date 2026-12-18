function outer(f) {
  {
    function f() {}
  }
  return f;
}
outer(7) === 7;
