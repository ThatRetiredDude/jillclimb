let caught,
  reads = 0,
  p = new Proxy(
    {},
    {
      ownKeys() {
        return {
          length: 2,
          0: 1,
          get 1() {
            reads++;
            return "x";
          },
        };
      },
    },
  );
try {
  Object.values(p);
} catch (e) {
  caught = e;
}
caught instanceof TypeError && reads === 0;
