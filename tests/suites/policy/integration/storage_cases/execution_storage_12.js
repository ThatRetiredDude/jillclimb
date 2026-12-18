const rx = /(a|b)+/g;
rx.lastIndex = -0;
const hit = "-ab".search(rx), first = RegExp.$1;
const miss = "!".search(rx);
const kept = Object.is(rx.lastIndex, -0) && RegExp.$1 === first;
const list = "ab-ba".match(rx), empty = "!".match(rx);
Object.defineProperty(rx, "lastIndex", { writable: false });
let refused = false;
try {
  "!".search(rx);
} catch (e) {
  refused = e instanceof TypeError;
}
hit === 1 && first === "b" && miss === -1 && kept
  && list.length === 2 && list[0] === "ab" && list[1] === "ba"
  && empty === null && refused && Object.is(rx.lastIndex, 0)
  && RegExp.$1 === "a";
