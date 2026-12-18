const get = Object.getOwnPropertyDescriptor(Promise, Symbol.species).get;
const p = Promise.resolve(3);
let reads = 0;
p.constructor = {
  get [Symbol.species]() {
    reads++;
    return 3;
  },
};
let blocked = false;
try {
  p.then(() => {
    throw 1;
  });
} catch (e) {
  blocked = e instanceof TypeError;
}
blocked && reads === 1 && get.call(null) === null
  && Object.is(get.call(-0), -0);
