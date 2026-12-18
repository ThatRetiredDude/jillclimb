let obj = { x: 1, y: 2 };
function* g(v) {
  for (let k in v) yield v;
}
let a = g(obj), b = g(obj);
a.next();
b.next();
a;
