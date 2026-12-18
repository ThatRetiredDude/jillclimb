let other = create();
let then = other.Function(
  "ok",
  "bad",
  "globalThis.resolvers = ok instanceof Function && bad instanceof Function; ok(3)",
);
let seen;
let target = Function.prototype.bind.call(other.Function(""), null);
let handler = new Proxy(target, {
  apply(t, r, args) {
    seen = args instanceof other.Array && args[0] === 3;
  },
});
Promise.resolve({ then }).then(handler);
seen === undefined && other.resolvers === undefined;
