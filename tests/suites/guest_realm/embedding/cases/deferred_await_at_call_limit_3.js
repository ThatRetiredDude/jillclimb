let revoked = false;
try {
  Array.isArray(proxy);
} catch (e) {
  revoked = e instanceof TypeError;
}
revoked && count === 1;
