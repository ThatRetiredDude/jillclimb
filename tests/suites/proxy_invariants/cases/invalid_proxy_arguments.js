// Invalid arguments are opaque even with hostile conversion hooks.
const message = "supply an object as the Proxy target and handler";
function poison() {
  throw 1;
}
Symbol.prototype.toString = BigInt.prototype.toString = poison;
const target = new Proxy({}, { get: poison });
for (const create of [(t, h) => new Proxy(t, h), Proxy.revocable]) {
  try {
    create(Symbol(), 0n);
    throw 2;
  } catch (e) {
    if (!(e instanceof TypeError) || e.message !== message) throw e;
  }
  try {
    create(target, 1n);
    throw 3;
  } catch (e) {
    if (!(e instanceof TypeError) || e.message !== message) throw e;
  }
}
true;
