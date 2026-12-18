const receiver = {}, proto = { marker: 7 };
function Maker() {
  const current = () => this, target = () => new.target;
  return (function*() {
    const values = {
      *[Symbol.iterator]() {
        yield current();
        yield target();
      },
    };
    return { __proto__: yield current(), pair: [...values] };
  })();
}
const plain = Maker.call(receiver), child = new Maker(), other = new Maker();
const p = plain.next(), c = child.next(), o = other.next();
const old = Maker.prototype;
Maker.prototype = {};
globalThis.Symbol = undefined;
!p.done && p.value === receiver && !c.done && !o.done
  && c.value !== o.value && Object.getPrototypeOf(c.value) === old;
