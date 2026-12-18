(size => {
  let input = {
    get length() {
      return size;
    },
    get 0() {
      throw input;
    },
  };
  try {
    Uint8Array.from(input);
    return false;
  } catch (e) {
    return e === input;
  }
});
