pairs.every(([a, read]) => {
  a[0] = 7;
  return read() === 7;
});
