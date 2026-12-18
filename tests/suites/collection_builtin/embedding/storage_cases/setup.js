const m = new Map([[1, 2]]), alias = m, i = m.keys();
i.next();
m.clear();
m.set(3, 8);
const k = {}, w = new WeakMap([[k, m]]);
