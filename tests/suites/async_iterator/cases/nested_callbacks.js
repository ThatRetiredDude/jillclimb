let count = 0,
  w,
  i = {
    next() {
      if (++count < 96) w.next();
      return {};
    },
  };
