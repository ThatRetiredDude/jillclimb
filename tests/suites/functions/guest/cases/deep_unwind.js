let i = 0;
const token = {};
function g(n) {
  try {
    if (n === 0) throw token;
    return g(n - 1);
  } finally {
    if (n !== i) throw 1;
    i++;
  }
}
g;
