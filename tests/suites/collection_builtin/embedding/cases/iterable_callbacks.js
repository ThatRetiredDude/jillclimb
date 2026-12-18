let set = new Set([1, 2, 2, 3]);
let m = new Map([[1, 4]]);
let groups = Map.groupBy(set, (v, i) => i % 2);
set.forEach(x => {
  if (x === 1) set.add(4);
  m.set(x, x * 2);
});
m.get(4) + groups.get(0)[1];
