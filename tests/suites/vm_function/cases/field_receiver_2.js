let saved;
class C {
  x = (saved = this, 17);
  constructor(p = this.x) {
    return { y: p };
  }
}
let other = new C();
saved.x === 17 && other.y === 17 && !("x" in other);
