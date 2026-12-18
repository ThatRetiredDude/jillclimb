function outer(f = 7, get = () => f) {
  async function* f() {
    yield 1;
  }
  function f() {
    return get() + 2;
  }
  {
    function f() {
      return 99;
    }
  }
  return f();
}
outer();
