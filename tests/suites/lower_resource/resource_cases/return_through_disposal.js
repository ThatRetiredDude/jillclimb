let n = 0;
function f() {
  try {
    using x = {
      id: 1,
      [Symbol.dispose]() {
        n = 10 * n + this.id;
      },
    };
    return 7;
  } finally {
    n = 10 * n + 2;
  }
}
f() + n;
