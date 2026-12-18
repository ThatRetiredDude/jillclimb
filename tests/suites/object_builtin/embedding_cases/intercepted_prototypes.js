let calls = 0,
  parent = {
    get x() {
      return 7;
    },
  },
  p = new Proxy(
    {},
    {
      getPrototypeOf() {
        calls++;
        return calls < 3 ? p : parent;
      },
    },
  );
let found = Object.prototype.isPrototypeOf.call(parent, p);
let get = Object.prototype.__lookupGetter__.call(p, "x");
found && calls === 4
  && get === Object.getOwnPropertyDescriptor(parent, "x").get;
