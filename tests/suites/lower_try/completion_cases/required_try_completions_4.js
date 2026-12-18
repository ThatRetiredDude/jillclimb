let n = 0;
function f() {
  try {
    throw {};
  } catch ({ x = ++n }) {
    x;
  } finally {
    n *= 3;
  }
}
f() === undefined && n === 3;
