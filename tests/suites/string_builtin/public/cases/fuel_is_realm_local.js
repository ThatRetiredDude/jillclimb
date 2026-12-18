let n;
try {
  n = "a".repeat(5000000).length;
} catch (e) {
  n = -1;
}
n;
