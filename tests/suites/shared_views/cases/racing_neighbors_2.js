var d = new DataView(a), v = new Uint8Array(a, 14, 2), ok = true;
for (let i = 1; i <= 127; i++) {
  d.setFloat64(6, i, true);
  v.setFromHex("abef");
  if (d.getFloat64(6, true) !== i || v.toHex() !== "abef") ok = false;
}
ok;
