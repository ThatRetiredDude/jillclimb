var answer;
function next(n) {
  return Array.fromAsync({
    length: 1,
    get 0() {
      return n === 0 ? 0 : next(n - 1).then(a => a[0] + 1);
    },
  });
}
next(128).then(a => answer = a[0]);
