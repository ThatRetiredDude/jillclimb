const p = Iterator.prototype;
const tag = Symbol.toStringTag;
let n = 0;
for (const k of ["constructor", tag]) {
  const d = Object.getOwnPropertyDescriptor(p, k);
  const i = Object.create(p);
  i[k] = 7;
  const own = Object.getOwnPropertyDescriptor(i, k);
  if (own.value === 7 && own.writable && own.configurable && own.enumerable)
    n++;
  const a = {
    set [k](v) {
      if (v === 9 && this === a) n++;
    },
  };
  if (d.set.call(a, 9) !== undefined) throw 1;
  const b = Object.create(a);
  d.set.call(b, 9);
  if (b[k] === 9) n++;
  try {
    d.set.call(p, 1);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
  try {
    d.set.call(8, 1);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
  const c = {};
  Object.defineProperty(c, k, { value: 0 });
  try {
    d.set.call(c, 1);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
n === 12;
