const Saved = late.read(), nested = new Saved()[token];
late.trace === "PKABTypeError" && Saved.before === "PKA"
  && Saved === late.read() && Saved.name === "Inner" && uninitialized(early)
  && nested.seen === "[]"
  && nested.toString() === "class { static seen = this.name }";
