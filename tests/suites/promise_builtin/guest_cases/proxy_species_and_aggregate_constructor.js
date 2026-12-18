let trace = 0, values;
const token = {};
const ctor = new Proxy(function() {}, {
  get(t, k, r) {
    if (r !== ctor) throw 1;
    if (k === Symbol.species) {
      trace = trace * 10 + 1;
      return ctor;
    }
    if (k === "resolve") {
      trace = trace * 10 + 3;
      return function(n) {
        if (this !== ctor) throw 2;
        return {
          then(ok) {
            ok(n);
          },
        };
      };
    }
    throw 3;
  },
  construct(t, args, c) {
    if (c !== ctor) throw 4;
    trace = trace * 10 + 2;
    args[0](v => {
      values = v;
    }, e => {
      throw e;
    });
    return token;
  },
});
const p = Promise.resolve(5);
p.constructor = ctor;
const a = p.then(n => n + 1);
const b = Promise.all.call(ctor, [8, 9]);
a === token && b === token && trace === 1223 && values[0] === 8
  && values[1] === 9;
