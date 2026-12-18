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
    if (
      !(e instanceof TypeError) || !e.message.includes("target")
      || !e.message.endsWith("Symbol()")
    ) throw e;
  }
  try {
    create(target, 1n);
    throw 3;
  } catch (e) {
    if (
      !(e instanceof TypeError) || !e.message.includes("handler")
      || !e.message.endsWith("BigInt")
    ) throw e;
  }
}
true;
