{
  using x = {
    [Symbol.dispose]() {
      throw 1;
    },
  };
  throw 2;
}
