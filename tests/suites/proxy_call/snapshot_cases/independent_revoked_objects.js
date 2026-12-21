// Neither cleared internal slot keeps the other object alive.
function cleared(member) {
  const pair = Proxy.revocable(function() {}, {});
  pair.revoke();
  return pair[member];
}
const revokeOnly = cleared("revoke");
const proxyOnly = cleared("proxy");
const active = Proxy.revocable({ x: 12 }, {});
