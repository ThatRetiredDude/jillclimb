let n = 0;
function f() {
  using r = {
    id: 4,
    [Symbol.dispose]() {
      ++n;
    },
  };
  return read();
  function read() {
    return r.id;
  }
}
f() + n;
