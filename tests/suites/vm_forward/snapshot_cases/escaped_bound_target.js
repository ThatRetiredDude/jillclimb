function Target() {}
function Factory() {
  this.read = () => new.target;
}
const alternate = Target.bind(null).bind(null);
const saved = Reflect.construct(Factory, [], alternate);
