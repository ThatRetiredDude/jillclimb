let order = 0;
const p = {
  get length() {
    order = 1;
    return 2;
  },
  get 0() {
    order = order * 10 + 3;
    this[1] = 5;
    const nested = [0, 1];
    Object.defineProperty(nested, "0", {
      get: function() {
        order = order * 10 + 4;
        nested[1] = 9;
        a[1] = 7;
        return [2, 3];
      },
    });
    return nested;
  },
};
const a = Object.create(p);
const depth = {
  valueOf: function() {
    order = order * 10 + 2;
    return 2;
  },
};
const t = Array.prototype.flat.call(a, depth);
order === 1234 && t.length === 4 && t[0] === 2 && t[1] === 3
  && t[2] === 9 && t[3] === 7;
