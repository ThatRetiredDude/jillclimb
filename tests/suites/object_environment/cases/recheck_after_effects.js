let x = 0,
  calls = 0,
  mask = { x: false },
  o = {
    x: 1,
    get [Symbol.unscopables]() {
      ++calls;
      return mask;
    },
  };
with (o) x += (mask.x = true, delete o.x, 8);
calls === 1 && o.x === 9 && x === 0;
