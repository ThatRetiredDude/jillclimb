const d = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
const error = TypeError("hidden");
Object.defineProperty(error, "message", {
  get() {
    throw 1;
  },
});
Object.defineProperty(error, "name", {
  get() {
    throw 2;
  },
});
!d.enumerable && d.configurable && d.get.length === 0 && d.set.length === 1
  && d.get.name === "get stack" && d.set.name === "set stack"
  && !Object.hasOwn(error, "stack") && error.stack === ""
  && SuppressedError(1, 2).stack === "" && AggregateError([]).stack === ""
  && Error.prototype.stack === undefined
  && Object.create(error).stack === undefined;
