let seen = 0;
Promise.race([]).then(() => {
  seen = 8;
}, () => {
  seen = 9;
});
const first = Promise.withResolvers();
const second = Promise.withResolvers();
Promise.race([first.promise, second.promise]).then(n => {
  seen = n;
}, e => {
  seen = -e;
});
second.reject(3);
first.resolve(4);
seen;
