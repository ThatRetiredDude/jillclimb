function F() {
  const arrow = () => eval("new.target");
  return arrow();
}
new F() === F;
