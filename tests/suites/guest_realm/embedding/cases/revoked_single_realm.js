let pair = Proxy.revocable(() => 1, {});
let rejected = false;
Promise.resolve(1).then(pair.proxy).catch(error =>
  rejected = error instanceof TypeError
);
pair.revoke();
!rejected;
