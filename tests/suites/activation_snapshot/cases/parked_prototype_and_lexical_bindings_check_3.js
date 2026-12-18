const last = other.next(8);
last.done && Object.getPrototypeOf(last.value) === Object.prototype
  && !Object.hasOwn(last.value, "__proto__")
  && last.value.pair[0] === o.value && last.value.pair[1] === Maker;
