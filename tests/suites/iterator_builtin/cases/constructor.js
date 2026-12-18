let count = 0;
try {
  Iterator();
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  new Iterator();
} catch (e) {
  if (e instanceof TypeError) count++;
}
function Target() {}
const obj = Reflect.construct(Iterator, [], Target);
Target.prototype = 9;
const alt = Reflect.construct(Iterator, [], Target);
const C = Iterator, p = C.prototype;
Iterator = 0;
count === 2 && obj.constructor === Target && alt.constructor === C
  && Object.getPrototypeOf(alt) === p && alt[Symbol.toStringTag] === "Iterator";
