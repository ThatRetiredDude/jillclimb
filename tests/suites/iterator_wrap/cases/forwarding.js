let calls = 0, sentinel = {};
const i = {
  [Symbol.iterator]: null,
  next() {
    if (this !== i || arguments.length) throw 1;
    return calls++ === 0 ? 99 : sentinel;
  },
};
const w = Iterator.from(i);
i.next = 1;
const a = w.return(8), b = w.return();
Object.defineProperty(i, "return", {
  get() {
    if (this !== i) throw 2;
    return function() {
      if (this !== i || arguments.length) throw 3;
      return false;
    };
  },
});
w !== i && w[Symbol.iterator]() === w && w instanceof Iterator
  && a !== b && a.done && a.value === undefined && b.done
  && w.next(7) === 99 && w.return(1) === false && w.next() === sentinel;
