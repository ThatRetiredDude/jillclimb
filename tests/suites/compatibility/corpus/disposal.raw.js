// Both ready and dormant reactions retain the source that owns disposal.
const dispose = (async function* () {})()[Symbol.asyncDispose];
const gate = Promise.withResolvers();
let fulfilled = false, rejected = false;
dispose.call({ return() { return Promise.resolve(9); } }).then(value => {
  fulfilled = value === undefined;
});
dispose.call({ return() { return gate.promise; } }).catch(error => {
  rejected = error === 42;
});
Promise.resolve().then(() => gate.reject(42));
!fulfilled && !rejected;
