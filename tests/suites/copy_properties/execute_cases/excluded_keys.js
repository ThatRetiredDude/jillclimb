const sym = Symbol();
const data = { a: 2, [sym]: 3, x: 7 };
const { a, [sym]: b, ...r } = data;
let c, t;
({ x: c, ...t } = data);
a === 2 && b === 3 && r.a === undefined && r[sym] === undefined && r.x === 7
  && c === 7 && t.x === undefined && t.a === 2 && t[sym] === 3;
