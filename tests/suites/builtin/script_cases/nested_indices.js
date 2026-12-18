const ranges = new Intl.Segmenter().segment("ab");
function index(n) {
  if (!n) return 1;
  return ranges.containing({
    valueOf() {
      return index(n - 1);
    },
  }).index;
}
try {
  index(64) === 1;
} catch (e) {
  false;
}
