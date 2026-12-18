function g(read = () => arguments) {
  {
    function arguments() {
      return 3;
    }
  }
  return arguments() === 3 && read().length === 0;
}
g();
