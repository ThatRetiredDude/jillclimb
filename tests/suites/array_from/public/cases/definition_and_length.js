let iter = {
  next() {
    return { value: 7 };
  },
  return() {
    closed = true;
    throw 99;
  },
};
iter[Symbol.iterator] = function() {
  return this;
};
let closed = false, target = {};
Object.defineProperty(target, "0", { value: 0 });
function C() {
  return target;
}
let failed = false;
try {
  Array.from.call(C, iter);
} catch (e) {
  failed = e instanceof TypeError && closed && target[0] === 0;
}
target = {
  set length(n) {
    throw this;
  },
};
iter.next = function() {
  return { done: true };
};
closed = false;
try {
  Array.from.call(C, iter);
  false;
} catch (e) {
  failed && !closed && e === target;
}
