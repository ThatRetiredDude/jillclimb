let a = child(), b = child(), log = "";
let pending = a.Promise.withResolvers();
let pair = Proxy.revocable(b.Object, {});
let f = pair.proxy.bind(null);
function failure(mark, owner) {
  return e => {
    log += Object.getPrototypeOf(e) === owner.TypeError.prototype ? mark : "!";
  };
}
a.Promise.resolve().then(f).catch(failure("A", b));
a.Promise.resolve({ then: f }).catch(failure("B", b));
pending.promise.then(f).catch(failure("C", a));
pair.revoke();
Promise.resolve().then(() => pending.resolve(1));
a.Promise.resolve(11).then().then(n => {
  log += n === 11 ? "P" : "!";
});
log === "";
