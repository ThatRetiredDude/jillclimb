let reason = {}, seen, closed = 0;
let seq = {
  next() {
    return { value: 1 };
  },
  return() {
    closed += 1;
    throw 2;
  },
};
seq[Symbol.iterator] = function() {
  return this;
};
try {
  Object.groupBy(seq, function() {
    throw reason;
  });
} catch (e) {
  seen = e;
}
seen === reason && closed === 1;
