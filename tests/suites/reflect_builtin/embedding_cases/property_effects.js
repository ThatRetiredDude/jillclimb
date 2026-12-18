Reflect.get(
  {
    get x() {
      return this.y;
    },
  },
  "x",
  { y: 42 },
) === 42;
