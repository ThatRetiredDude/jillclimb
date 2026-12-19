const trace = [];
const num = n => ({
  valueOf() {
    trace.push(n);
    return n;
  },
});
const proto = Object.create(Date.prototype);
const target = new Proxy(function() {}, {
  get(obj, key) {
    trace.push(key);
    return proto;
  },
});
const args = [
  num(99),
  num(11),
  num(31),
  num(23),
  num(59),
  num(59),
  num(987),
  num(42),
];
const date = Reflect.construct(Date, args, target);
trace.join() === "99,11,31,23,59,59,987,prototype"
  && Object.getPrototypeOf(date) === proto
  && date.getFullYear() === 1999 && date.getMonth() === 11
  && date.getDate() === 31
  && date.getHours() === 23 && date.getMinutes() === 59
  && date.getSeconds() === 59
  && date.getMilliseconds() === 987;
