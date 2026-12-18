const options = { granularity: "sentence" };
const el = new Intl.Segmenter("el", options);
const en = new Intl.Segmenter("en", options);
function check(mark) {
  const middle = "0" + mark + " ";
  const text = "A. " + middle + "b";
  const s = el.segment(text);
  const first = s.containing(0),
    second = s.containing(4),
    last = s.containing(6);
  return en.segment(text).containing(3).segment === text
    && first.segment === "A. " && second.segment === middle
    && second.index === 3
    && last.segment === "b" && last.index === 6 && !("isWordLike" in second);
}
check(";") && check("\u037e")
  && en.segment("A. 0").containing(3).segment === "0"
  && en.segment("A. 0b").containing(3).segment === "A. 0b";
