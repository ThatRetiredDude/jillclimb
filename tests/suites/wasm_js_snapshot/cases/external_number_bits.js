// Staged and live external references preserve their exact input bits.
if (!Object.is(slots.get(1), -0)) throw 8;
const first = numbers.bits(a);
const second = numbers.bits(b);
if (first === second || !Object.is(a, b)) throw 1;
if (numbers.bits(globals.x.value) !== first) throw 2;
if (numbers.bits(globals.y.value) !== second) throw 3;
if (numbers.bits(slots.get(0)) !== second) throw 4;

if (numbers.bits(pair.x.value) !== numbers.bits(c)) throw 6;
if (numbers.bits(pair.y.value) !== numbers.bits(c)) throw 7;

// Reusing a key or interning a new one cannot change an existing reference.
for (const value of [
  a,
  b,
  NaN,
  -0,
  0,
  numbers.number(0x3ff0000000000002n),
  Infinity,
  -Infinity,
]) {
  slots.set(0, value);
  if (numbers.bits(slots.get(0)) !== numbers.bits(value)) throw 5;
}
const again = new W.Instance(imports, { "": { x: b, y: a } }).exports;
numbers.bits(again.x.value) === second && numbers.bits(again.y.value) === first;
