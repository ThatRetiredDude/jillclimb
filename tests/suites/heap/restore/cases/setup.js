const locale = new Intl.Locale("en-us");
const words = new Intl.Segmenter("en", { granularity: "grapheme" })
  .segment("a\u0308💡z")[Symbol.iterator]();
const values = Iterator.concat([1, 2], [3]);
const pairs = Iterator.zip([words, values]);
const row = pairs.next().value;
row[0].segment === "a\u0308" && row[1] === 1;
