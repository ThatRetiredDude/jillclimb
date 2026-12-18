let n = 0;
try {
  try {
    throw null;
  } catch ({ x }) {
    n = 10;
  } finally {
    n++;
  }
} catch {
  n += 2;
}
n;
