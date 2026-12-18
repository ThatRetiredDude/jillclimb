// Check capture aliases, progress through surrogate pairs and observable RegExp dispatch.
(function() {
  for (const letter of "abc") {
    if (alternatives.exec(letter).groups.n !== letter) return "duplicate names";
  }
  const second = matches.next().value;
  if (
    first.indices.groups.n !== first.indices[1]
    || second.indices.groups.n.join() !== "3,4"
    || matches.next().value.groups.n !== "c" || !matches.next().done
    || nested.lastIndex !== 0
  )
    return "match iterator";
  if (
    !token.test(input) || token.calls !== 2 || token.lastIndex !== input.length
    || token.flags !== "diuy" || !word.input.startsWith("π:")
  ) return "sticky subclass";
  token.lastIndex = 0;
  if (
    input.replace(token, "$<key>+$<key>") !== "π+π;é:É" || token.calls !== 3
    || input.split(";")[0].replace(":", "→") !== "π→Π"
  ) return "capture replacement";
  if (
    !escaped.test("a-b / []")
    || "alpha βeta".match(consonants).join() !== "lph,t"
  )
    return "Unicode sets";
  if (
    "#42".search(digits) !== 1
    || "#1 #23".replace(digits, "<$1>") !== "#<1> #<23>"
    || "a:b::c".split(new Token("(:+)"), 4).join() !== "a,:,b,::"
    || "a1b2".replaceAll(/(?<n>\d)/g, (...args) => +args.at(-1).n + 1)
      !== "a2b3"
  )
    return "pattern protocols";
  if (
    text.normalize("NFC").toUpperCase() !== "🚀ÉSS"
    || "Iİ".toLocaleLowerCase("tr") !== "ıi" || text.codePointAt(0) !== 0x1f680
    || malformed.isWellFormed() || malformed.toWellFormed() !== "�" + text + "�"
    || decodeURIComponent(encodeURIComponent(text)) !== text
    || decodeURI(encodeURI("a/" + text)) !== "a/" + text
  ) return "text encoding";
  return true;
})();
