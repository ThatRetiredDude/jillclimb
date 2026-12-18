function make(s) {
  return (n) => s += n;
}
let inc = make(2);
inc;
