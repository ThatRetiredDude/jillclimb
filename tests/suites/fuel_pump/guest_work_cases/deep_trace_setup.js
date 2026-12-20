function dive(n) {
  if (n === 0) throw new Error();
  dive(n - 1);
}
