const revoked = Proxy.revocable({}, {});
revoked.revoke();
let seen = 0;
const d = Promise.withResolvers();
d.promise.then(() => {
  seen = -1;
}, e => {
  seen = e instanceof TypeError ? 1 : -2;
});
d.resolve(revoked.proxy);
d.reject(42);
d.resolve(0);
seen;
