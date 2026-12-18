const dispose = Iterator.prototype[Symbol.dispose];
let log = 0;
const i = {
  get return() {
    if (this === i) log = 1;
    return function() {
      if (this === i && !arguments.length) log = log * 10 + 2;
      return 8;
    };
  },
};
const v = dispose.call(i, 9);
try {
  dispose.call({ return: 1 });
} catch (e) {
  if (e instanceof TypeError) log = log * 10 + 3;
}
try {
  dispose.call(undefined);
} catch (e) {
  if (e instanceof TypeError) log = log * 10 + 4;
}
v === undefined && dispose.call({ return: null }) === undefined && log === 1234;
