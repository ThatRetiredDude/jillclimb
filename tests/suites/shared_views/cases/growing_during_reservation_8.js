var inner,
  before = src.at({
    valueOf() {
      inner = src.with(-2, 100);
      return 3;
    },
  });
inner.toHex() === "276404" && before === undefined && src.at(3) === 42;
