const cluster = "\ud83d\ude00\ufe0f";
const input = "\r\n" + cluster + "\ud800";
const parts = new Intl.Segmenter("en").segment(input);
const cursor = parts[Symbol.iterator](), alias = cursor;
const first = cursor.next().value;
first.index = 99;
let log = "";
const index = {
  [Symbol.toPrimitive](hint) {
    log += hint;
    const inner = parts.containing({
      valueOf() {
        log += alias.next().value.index;
        return 3;
      },
    });
    return inner.segment === cluster && inner.index === 2 ? -0 : 3;
  },
};
first.segment === "\r\n" && first.input === input;
