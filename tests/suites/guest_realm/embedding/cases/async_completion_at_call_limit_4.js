let called = false;
const obj = {
  get then() {
    called = true;
  },
};
true;
