const current = {};
const unused = new Proxy(
  { cause: null },
  {
    has() {
      throw 1;
    },
    get() {
      throw 2;
    },
  },
);
const e = SuppressedError(current, current, true, unused);
e.error === current && e.suppressed === current
  && e.toString() === "SuppressedError: true"
  && Error.isError(e) && !Object.hasOwn(e, "cause");
