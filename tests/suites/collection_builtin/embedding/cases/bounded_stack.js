let m = new Map();
function insert(k) {
  try {
    return k === 0 ? 0 : 1 + m.getOrInsertComputed(k - 1, insert);
  } catch (e) {
    return 999;
  }
}
m.getOrInsertComputed(128, insert);
