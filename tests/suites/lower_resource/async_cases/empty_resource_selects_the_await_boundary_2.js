{
  await using a = {
    [Symbol.asyncDispose]() {
      events += "A";
    },
  };
  await using b = null;
}
events += "D";
return true;
