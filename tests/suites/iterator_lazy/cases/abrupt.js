let closed = 0, ok = 0;
const j = {
  next() {
    return { value: 4 };
  },
  return() {
    closed++;
    throw 8;
  },
};
const bad = {
  next() {
    return {
      get value() {
        throw 6;
      },
    };
  },
  return() {
    throw 11;
  },
};
const p = Iterator.prototype;
for (const h of [
  p.take.call(bad, 1),
  p.map.call(j, () => {
    throw 6;
  }),
  p.flatMap.call(j, () => bad),
]) {
  try {
    h.next();
  } catch (e) {
    if (e === 6) ok++;
  }
  if (h.next().done && h.return().done) ok++;
}
for (const x of ["a", null, {}, { next: {} }]) {
  const h = p.flatMap.call(j, () => x);
  try {
    h.next();
  } catch (e) {
    if (e instanceof TypeError && h.next().done) ok++;
  }
}
const missing = p.take.call({}, 1);
try {
  missing.next();
} catch (e) {
  if (e instanceof TypeError && missing.next().done) ok++;
}
closed === 6 && ok === 11;
