let n = 0, ok = 0;
const p = Iterator.prototype, reason = {};
const i = {
  get next() {
    throw 9;
  },
  get return() {
    n++;
    throw 8;
  },
};
const t = {
  valueOf() {
    throw reason;
  },
};
for (const f of [p.map, p.filter, p.flatMap]) {
  try {
    f.call(i, null);
  } catch (e) {
    if (e instanceof TypeError) ok++;
  }
}
for (const f of [p.take, p.drop]) {
  for (const x of [undefined, NaN, -Infinity, -1, 9007199254740992]) {
    try {
      f.call(i, x);
    } catch (e) {
      if (e instanceof RangeError) ok++;
    }
  }
  try {
    f.call(i, Symbol());
  } catch (e) {
    if (e instanceof TypeError) ok++;
  }
  try {
    f.call(i, t);
  } catch (e) {
    if (e === reason) ok++;
  }
  try {
    f.call(1, t);
  } catch (e) {
    if (e instanceof TypeError) ok++;
  }
}
ok === 19 && n === 17;
