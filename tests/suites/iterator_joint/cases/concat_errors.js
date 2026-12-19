let n = 0;
for (
  const bad of [0, "abc", null, {}, { next() {} }, { [Symbol.iterator]: 1 }]
) {
  try {
    Iterator.concat([], bad);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
const h = Iterator.concat({
  [Symbol.iterator]() {
    return 1;
  },
});
try {
  h.next();
} catch (e) {
  if (e instanceof TypeError) n++;
}
// A missing next is observable only when the opened iterator is stepped.
const missing = Iterator.concat({
  [Symbol.iterator]() {
    return {};
  },
});
try {
  missing.next();
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 8 && missing.next().done && h.next().done && Iterator.concat().next().done
  && Iterator.concat({
    [Symbol.iterator]() {
      throw 1;
    },
  }).return().done;
