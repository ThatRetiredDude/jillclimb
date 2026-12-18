function first(remove) {
  const map = new Map();
  const values = map.values();
  map.getOrInsertComputed(1, key => {
    map.set(key, 1);
    map.set(2, 2);
    if (remove) map.delete(key);
    return 3;
  });
  return values.next().value;
}
first(false) === 3 && first(true) === 2;
