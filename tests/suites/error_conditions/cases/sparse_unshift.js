const last = 2 ** 32 - 2;
const items = [];
items[last] = 3;
throws(RangeError, () => items.unshift(8));
items[0] === 8 && !(last in items) && items[last + 1] === 3
  && items.length === last + 1;
