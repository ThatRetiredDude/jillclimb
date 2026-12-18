let source = child(), other = child(), log = "";
function attach(p, world, rejected, bound = false) {
  function callback(mark, owner) {
    let proxy = new owner.Proxy(source.Object, {
      apply(_, receiver, args) {
        log += receiver === undefined && args.length === 1
            && Object.getPrototypeOf(args) === owner.Array.prototype
          ? mark + args[0]
          : "!";
      },
    });
    return bound ? owner.Function.prototype.bind.call(proxy, undefined) : proxy;
  }
  p.constructor = {
    [Symbol.species]: function(executor) {
      executor(
        callback("F", rejected ? source : world),
        callback("R", rejected ? world : source),
      );
    },
  };
  // The opposite arm can have a handler in a different realm.
  const unused = bound ? source.Object : undefined;
  world.Promise.prototype.then.call(
    p,
    rejected ? unused : undefined,
    rejected ? undefined : unused,
  );
}
attach(source.Promise.resolve(1), globalThis, false);
attach(source.Promise.reject(2), other, true);
let a = source.Promise.withResolvers(), b = source.Promise.withResolvers();
attach(a.promise, globalThis, false);
attach(a.promise, other, false, true);
attach(b.promise, other, true, true);
attach(b.promise, globalThis, true);
Promise.resolve().then(() => {
  a.resolve(3);
  b.reject(4);
});
log === "";
