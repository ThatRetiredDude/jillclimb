function compare(n) {
  if (n === 0) return 0;
  return Temporal.Duration.compare(
    { days: n },
    {
      get days() {
        return n + compare(n - 1);
      },
    },
  );
}
try {
  compare(128);
} catch (e) {
  99;
}
