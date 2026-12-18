function test() {
  let hits = 0,
    o = {
      get m() {
        hits++;
        return function() {
          return this;
        };
      },
    };
  with (o) { return m(delete o.m) === o && hits === 1 && !("m" in o); }
}
test();
