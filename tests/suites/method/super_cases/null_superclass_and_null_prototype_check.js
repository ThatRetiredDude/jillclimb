Base.prototype = { value: 23 };
class Later extends Base {
  read() {
    return super.value;
  }
}
parent(Empty) === Function.prototype && parent(Child) === Base
  && parent(Empty.prototype) === null && parent(Child.prototype) === null
  && parent(Later) === Base && parent(Later.prototype) === Base.prototype;
