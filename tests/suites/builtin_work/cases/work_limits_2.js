const a = [];
a[1000000] = 1;
try {
  a.sort();
} catch (e) {
  1;
}
