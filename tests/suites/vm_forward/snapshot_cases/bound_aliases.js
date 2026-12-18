const shared = { value: 10 };
function f(ref, tens, ones) {
  if (this !== shared || ref !== shared) throw 1;
  this.value = this.value + tens * 10 + ones;
  return this.value;
}
const bound = f.bind(shared, shared).bind({}, 2);
const alias = bound;
