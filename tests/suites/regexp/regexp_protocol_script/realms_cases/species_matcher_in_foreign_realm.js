const F = create(), rx = /(a)/gd;
rx.constructor = { [Symbol.species]: F.RegExp };
const iter = rx[Symbol.matchAll]("aba");
const first = iter.next(), second = iter.next(), end = iter.next();
iter instanceof Object && first instanceof Object && !first.done && !second.done
  && first.value instanceof F.Array && first.value[1] === "a"
  && second.value.indices instanceof F.Array && second.value.indices[1][0] === 2
  && end.done && rx.lastIndex === 0;
