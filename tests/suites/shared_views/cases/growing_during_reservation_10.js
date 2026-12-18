var reverse, copy;
var same = src.sort((x, y) => {
  if (!copy)
    copy = src.toSorted((i, j) => {
      if (!reverse) reverse = src.toReversed();
      return i - j;
    });
  return y - x;
});
reverse.toHex() === "040327" && copy.toHex() === "020304"
  && same === src && same.toHex() === "0403022a2b000000";
