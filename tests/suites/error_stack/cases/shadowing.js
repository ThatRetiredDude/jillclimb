const e = new RangeError();
const d = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
Error = 0;
e.stack = "guest";
const own = Object.getOwnPropertyDescriptor(e, "stack");
d.set.call(e, "changed");
const changed = e.stack;
delete e.stack;
own.writable && own.configurable && own.enumerable
  && own.value === "guest" && changed === "changed" && e.stack === "";
