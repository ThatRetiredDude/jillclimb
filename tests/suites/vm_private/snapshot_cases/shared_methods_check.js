let c = new A(), duplicate = false;
try {
  new Stamp(Stamp);
} catch (e) {
  duplicate = e.name === "TypeError";
}
Stamp.ok(Stamp) && duplicate && a.has(c) && !b.has(c)
  && m === a.capture() && m === c.capture() && m !== b.capture()
  && m.call(a) === 6 && m.call(c) === 5 && A.next() === 9 && B.next() === 10;
