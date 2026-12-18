try {
  const a = new Uint8Array(67108865);
  a[67108864] = 37;
  a[67108864];
} catch (_) {
  -1;
}
