const w = WebAssembly, g = child();
const tag = new w.Tag({ parameters: ["i32"] });
let log = "";
const proto = Object.create(null);
const get = new Proxy(function() {}, {
  apply(_, receiver, args) {
    log += Object.getPrototypeOf(args) === Array.prototype ? "p" : "f";
    return proto;
  },
});
const NT = new Proxy(function() {}, { get });
const params = {
  get parameters() {
    log += "a";
    return [];
  },
};
const options = {
  get traceStack() {
    log += "o";
    return false;
  },
};
const a = g.Reflect.construct(w.Tag, [params], NT);
const values = [{
  valueOf() {
    log += "v";
    return 0;
  },
}];
const b = g.Reflect.construct(w.Exception, [tag, values, options], NT);
const c = g.Reflect.construct(w.RuntimeError, [], NT);
try {
  g.Reflect.construct(w.Tag, [null], NT);
} catch (e) {
  log += e instanceof TypeError ? "t" : "x";
}
try {
  g.Reflect.construct(w.Module, [{}, options], NT);
} catch (e) {
  log += e instanceof TypeError ? "t" : "x";
}
const rev = Proxy.revocable(function() {}, {
  get() {
    rev.revoke();
    return 0;
  },
});
try {
  g.Reflect.construct(w.Tag, [params], rev.proxy);
} catch (e) {
  log += e instanceof TypeError ? "t" : "x";
}
if (![a, b, c].every(value => Object.getPrototypeOf(value) === proto)) throw 1;
// Failed tag conversion closes the iterator before prototype lookup.
// A second throw from return() cannot replace the original exception.
const reason = {};
let closed = false;
function* parameters() {
  try {
    yield {
      toString() {
        throw reason;
      },
    };
  } finally {
    closed = true;
    throw 2;
  }
}
try {
  g.Reflect.construct(w.Tag, [{ parameters: parameters() }], NT);
  throw 3;
} catch (e) {
  if (e !== reason || !closed) throw e;
}
log === "apopvpttat";
