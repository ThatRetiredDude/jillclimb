const W = WebAssembly;
[W.CompileError, W.LinkError, W.RuntimeError].every(ctor => {
  let log = "";
  const NT = new Proxy(function() {}, {
    get() {
      log += "p";
      return null;
    },
  });
  const message = {
    toString() {
      log += "m";
      return "why";
    },
  };
  const err = Reflect.construct(ctor, [message, { cause: 42 }], NT);
  class Derived extends ctor {}
  return log === "pm" && Object.getPrototypeOf(ctor) === Error
    && Object.getPrototypeOf(err) === ctor.prototype
    && err.cause === 42 && err.message === "why" && err instanceof Error
    && new Derived() instanceof Derived && ctor("x") instanceof ctor
    && ctor.prototype.constructor === ctor;
});
