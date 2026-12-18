var a = new Uint8Array(2);
try {
  a.toSorted((x, y) => x - y);
} catch (e) {
  1;
}
