class C {
  x = () => super.x;
  static {
    new.target;
    super.x;
  }
}
