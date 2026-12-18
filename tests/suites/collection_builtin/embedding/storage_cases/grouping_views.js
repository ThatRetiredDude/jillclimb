const key = {}, a = { key }, b = { key }, c = { key: {} };
const groups = Map.groupBy([a, c, b], obj => obj.key);
const first = groups.getOrInsert(key, false);
groups.size === 2 && first.length === 2
  && first[0] === a && first[1] === b && groups.get(c.key)[0] === c;
