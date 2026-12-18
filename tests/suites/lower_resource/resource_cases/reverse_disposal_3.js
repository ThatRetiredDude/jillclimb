let n = 0, r = {};
r[Symbol.dispose] = () => n++;
try {
  using a = r, b = missing, c = r;
} catch (e) {
  n += 2;
}
n;
