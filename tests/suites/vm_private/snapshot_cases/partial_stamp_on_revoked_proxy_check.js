let duplicate = false, revoked = false;
try {
  new Stamp(proxy);
} catch (e) {
  duplicate = e instanceof TypeError;
}
try {
  proxy.x;
} catch (e) {
  revoked = e instanceof TypeError;
}
thrown === token && calls === 1 && duplicate && revoked && Stamp.test(proxy);
