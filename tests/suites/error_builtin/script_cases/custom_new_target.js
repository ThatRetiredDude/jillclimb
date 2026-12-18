function Target() {}
let log = "";
const message = {
  toString() {
    log += "a";
    return 17;
  },
};
const options = Object.create({
  get cause() {
    log += "b";
  },
});
const e = Reflect.construct(RangeError, [message, options], Target);
const c = Object.getOwnPropertyDescriptor(e, "cause");
log === "ab" && e.message === "17" && Error.isError(e)
  && Object.getPrototypeOf(e) === Target.prototype
  && c.value === undefined && c.writable && c.configurable && !c.enumerable;
