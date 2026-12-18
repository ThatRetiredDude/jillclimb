{
  using a = {
    [Symbol.dispose]() {
      events += "S";
    },
  };
  await using b = null;
}
events += "D";
return true;
