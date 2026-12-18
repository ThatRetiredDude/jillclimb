switch (2) {
  case 1:
    function f() {}
  case 2:
    function f() {
      return 4;
    }
}
f() === 4;
