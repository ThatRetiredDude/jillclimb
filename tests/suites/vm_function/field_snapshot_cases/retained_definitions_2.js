let k = Symbol("key"), n = 0;
let make = key =>
  class {
    [key] = () => this;
    ["\uD800"] = key;
    index = ++n;
  };
let A = make(k), B = make("b");
let before = new A(), alias = before;
