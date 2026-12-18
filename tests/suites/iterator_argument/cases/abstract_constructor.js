const Original = Iterator, Bound = Original.bind(null), Type = TypeError;
Iterator = TypeError = null;
const called = "cannot call Iterator without 'new'";
const direct = "subclass Iterator instead of constructing it directly";
const poison = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
let count = 0, previous;
for (const [f, message] of [
  [() => Original(poison), called],
  [() => Bound(poison), called],
  [() => new Original(poison), direct],
  [() => new Bound(poison), direct],
]) {
  try {
    f();
  } catch (e) {
    if (
      Object.getPrototypeOf(e) === Type.prototype
      && e !== previous && e.message === message
    ) ++count;
    previous = e;
  }
}
let reads = 0;
const proto = Object.create(null);
const Other = new Proxy(function() {}, {
  get(t, k) {
    if (k !== "prototype") throw 2;
    ++reads;
    return proto;
  },
});
const derived = Reflect.construct(Original, [poison], Other);
const fallback = Reflect.construct(Original, [], Bound);
count === 4 && reads === 1 && Object.getPrototypeOf(derived) === proto
  && Object.getPrototypeOf(fallback) === Original.prototype;
