var arguments = 1;
(() => {
  let v = arguments;
  {
    function arguments() {
      return 2;
    }
  }
  return v === 1 && arguments() === 2;
})() && arguments === 1;
