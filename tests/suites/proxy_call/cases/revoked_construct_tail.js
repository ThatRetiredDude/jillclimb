"use strict";
function Alternate() {}
function Target() {
  throw 1;
}
const tail = new Proxy(function() {
  return false;
}, {});
let called = false;
const pair = Proxy.revocable(Target, {
  get construct() {
    pair.revoke();
    return function(target, args, newTarget) {
      called = target === Target && newTarget === Alternate && args[0] === 7;
      return tail();
    };
  },
});
let rejected = false;
try {
  Reflect.construct(pair.proxy, [7], Alternate);
} catch (e) {
  rejected = e instanceof TypeError;
}
called && rejected;
