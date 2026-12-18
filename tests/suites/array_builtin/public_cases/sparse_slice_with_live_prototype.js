const last = 4294967294, first = last / 2;
const a = new Array(last + 1), parent = Object.create(Array.prototype);
a[last] = 8;
Object.defineProperty(a, first, {
  get() {
    delete this[last];
    Object.setPrototypeOf(this, parent);
    Object.defineProperty(parent, last, { value: 9 });
    parent[12] = 1;
    return this === a ? 7 : 0;
  },
});
const result = a.slice(11);
result.length === last - 10 && !Object.hasOwn(result, 1)
  && result[first - 11] === 7 && result[last - 11] === 9
  && Object.hasOwn(result, last - 11) && !Object.hasOwn(a, last);
