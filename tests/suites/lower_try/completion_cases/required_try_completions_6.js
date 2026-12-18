let n = 0;
function f() {
  try {
    throw {
      get x() {
        throw 11;
      },
    };
  } catch ({ x }) {
    return -1;
  } finally {
    ++n;
  }
}
try {
  f();
} catch (e) {
  e + n;
}
