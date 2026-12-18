let other = create(), third = create();
let seen = [];
function failure(code, ctor) {
  return e => seen.push(e instanceof ctor ? code : -code);
}
let early = Proxy.revocable(other.Function(""), {});
let afterwards = Proxy.revocable(other.Function(""), {});
let pending = third.Promise.withResolvers();
let late = third.Promise.withResolvers();
let handlers = [early.proxy, afterwards.proxy.bind(null)];
pending.promise.then(handlers[0]).catch(failure(1, third.TypeError));
pending.promise.then(handlers[1]).catch(failure(2, other.TypeError));
late.promise.catch(handlers[1]).catch(failure(3, third.TypeError));
early.revoke();
pending.resolve(11);
afterwards.revoke();
late.reject(12);
let adopted = Proxy.revocable(other.Function(""), {});
third.Promise.resolve({ then: adopted.proxy }).catch(
  failure(4, other.TypeError),
);
adopted.revoke();
third.Promise.resolve({ then: adopted.proxy }).catch(
  failure(5, third.TypeError),
);
let done = other.Promise.resolve(1);
third.Promise.prototype.then.call(done, handlers[0]).catch(
  failure(6, third.TypeError),
);
let live = Proxy.revocable(other.Function(""), {});
Promise.resolve().then(live.proxy).catch(failure(7, other.TypeError));
live.revoke();
seen.length === 0;
