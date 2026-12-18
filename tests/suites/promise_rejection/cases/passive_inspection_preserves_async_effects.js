var seen = 0, finish, reason = new TypeError();
new Promise(resolve => {
  finish = resolve;
}).then(() => {
  seen++;
});
let child = Promise.resolve().then(() => {
  seen++;
  throw reason;
});
throw reason;
