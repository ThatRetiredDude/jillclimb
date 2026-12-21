// Revocation remains idempotent and callable shape survives collection.
if (revokeOnly() !== undefined || typeof proxyOnly !== "function") throw 1;
if (active.proxy.x !== 12) throw 2;
active.revoke();
for (const value of [active.proxy, proxyOnly]) {
  try {
    Reflect.get(value, "x");
    throw 3;
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
  }
}
true;
