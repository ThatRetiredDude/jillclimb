function C() {}
let visits = 0;
const node = new Proxy(
  {},
  {
    getPrototypeOf() {
      return ++visits < 512 ? node : C.prototype;
    },
  },
);
node instanceof C && visits === 512;
