let seen = 0;
const keys = {
  length: Infinity,
  get 0() {
    ++seen;
    return 7;
  },
  get 1() {
    throw 1;
  },
};
throws(
  TypeError,
  () => Reflect.ownKeys(new Proxy({}, { ownKeys: () => keys })),
);
seen === 1;
