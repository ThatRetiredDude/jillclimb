function outer({ f }) {
  {
    function f() {}
  }
  return f;
}
outer({ f: 7 }) === 7;
