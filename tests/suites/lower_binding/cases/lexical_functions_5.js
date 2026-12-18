let r;
{
  r = f();
  label: function f() {
    return 5;
  }
}
r === 5 && f() === 5;
