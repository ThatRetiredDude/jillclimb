const s = "𐀀\udfff";
const it = s[Symbol.iterator]();
const pair = it.next();
const lone = it.next();
s[0].charCodeAt(0) === 0xd800 && pair.value.length === 2
  && lone.value === s[2] && !lone.done && it.next().done && it.next().done;
