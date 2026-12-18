const value = {
  get then() {
    events += "T";
    throw 0;
  },
};
{
  await using a = {
    [Symbol.dispose]() {
      events += "F";
      return value;
    },
  };
  using b = {
    [Symbol.dispose]() {
      events += "S";
      return value;
    },
  };
}
events += "D";
return true;
