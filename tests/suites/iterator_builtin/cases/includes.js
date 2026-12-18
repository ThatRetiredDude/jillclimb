const m = Iterator.prototype.includes;
let effects = 0, err = {};
const skipped = {
  next() {
    return {
      get value() {
        throw err;
      },
    };
  },
  return() {
    effects = 1;
    return {};
  },
};
try {
  m.call(skipped, 1, 1);
} catch (e) {
  if (e === err) effects += 2;
}
let closed = 0, t = 0, r = 0;
const i = {
  get next() {
    throw err;
  },
  return() {
    closed++;
    throw err;
  },
};
for (const skip of [NaN, 0.5, {}, null, "1", -Infinity, -1, 9007199254740992]) {
  try {
    m.call(i, 1, skip);
  } catch (e) {
    if (e instanceof TypeError) t++;
    if (e instanceof RangeError) r++;
  }
}
effects === 2 && t === 5 && r === 3 && closed === 8
  && [NaN].values().includes(NaN) && [0].values().includes(-0, -0)
  && ![1].values().includes(1, Infinity) && ![0, 1].values().includes(0, 1);
