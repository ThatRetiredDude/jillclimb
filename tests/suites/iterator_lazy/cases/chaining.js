let opened = 0, n = 0, calls = 0;
const obj = {
  get next() {
    opened++;
    return function() {
      if (this !== obj || arguments.length) throw 1;
      return { value: ++n };
    };
  },
};
const mapped = Iterator.prototype.map.call(obj, function(v, i) {
  "use strict";
  if (this !== undefined || arguments.length !== 2 || i !== calls++) throw 2;
  return v + i;
});
const h = mapped.filter((v, i) => i % 2).take(2);
Object.defineProperty(obj, "next", { value: 1 });
opened === 1 && n === 0 && calls === 0 && h instanceof Iterator
  && h[Symbol.iterator]() === h
  && h.next(8).value === 3 && h.next().value === 7 && h.next().done
  && h.return(9).value === undefined && n === 4 && calls === 4
  && mapped.next().done;
