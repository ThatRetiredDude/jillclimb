let calls = 0;
function unexpected() {
  throw "unexpected";
}
let receiver = new Proxy(function() {}, {
  get: unexpected,
  construct: unexpected,
});
let empty = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    calls++;
    return {
      done: true,
      get value() {
        unexpected();
      },
    };
  },
  get return() {
    unexpected();
  },
};
let map = Map.groupBy.call(receiver, empty, unexpected);
calls === 1 && Object.getPrototypeOf(map) === Map.prototype && map.size === 0
  && Object.getOwnPropertyDescriptor(Map, Symbol.species).get.call(receiver)
    === receiver
  && Object.getOwnPropertyDescriptor(Set, Symbol.species).get.call(receiver)
    === receiver;
