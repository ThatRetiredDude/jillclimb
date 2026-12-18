let n = 0,
  o = {
    get x() {
      n += 1;
      try {
        return n < 64 ? Object.values(o)[0] + 1 : 1;
      } catch (e) {
        return 0;
      }
    },
  };
Object.values(o)[0];
