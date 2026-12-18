let closed = 0, errors = 0;
try {
  Iterator.zip([{
    [Symbol.iterator]() {
      return false;
    },
  }]);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
const item = {
  [Symbol.iterator]() {
    return {
      get next() {
        throw 9;
      },
      return() {
        closed++;
        return {};
      },
    };
  },
};
try {
  Iterator.zipKeyed({ item });
} catch (e) {
  if (e === 9) errors++;
}
const padding = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return {
      done: true,
      get value() {
        throw 7;
      },
    };
  },
  return() {
    closed++;
    return {};
  },
};
const h = Iterator.zip([[], [1]], { mode: "longest", padding });
const row = h.next().value;
errors === 2 && closed === 0 && row[0] === undefined && row[1] === 1
  && h.next().done;
