const a = [];
a[0] = a;
try {
  a.flat(Infinity);
} catch (e) {
  42;
}
