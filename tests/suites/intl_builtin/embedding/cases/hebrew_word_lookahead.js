const input = "א\u0022\u0301ב\r\nא\u0022\u0301z";
const words = new Intl.Segmenter("en", { granularity: "word" }).segment(input);
const it = words[Symbol.iterator]();
function part(start, text, word) {
  const row = it.next();
  const end = words.containing(start + text.length - 1);
  return !row.done && row.value.input === input && row.value.index === start
    && row.value.segment === text && row.value.isWordLike === word
    && end.index === start && end.segment === text && end.isWordLike === word;
}
part(0, "א\u0022\u0301ב", true) && part(4, "\r\n", false)
  && part(6, "א", true) && part(7, "\u0022\u0301", false)
  && part(9, "z", true) && it.next().done;
