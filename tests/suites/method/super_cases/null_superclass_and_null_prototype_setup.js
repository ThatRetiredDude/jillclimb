function Base() {
  this.target = new.target;
}
Base.prototype = null;
class Child extends Base {}
class Empty extends null {}
let parent = Object.getPrototypeOf;
