// Recompiling the same names used to change the work claimed by v22 images.
const alternatives = /(?<n>a)|(?<n>b)|(?<n>c)/;
const nested = /(?<n>a)|(?:(?<n>b)|(?<n>c))/dg;
const matches = "a🍏b🍊c".matchAll(nested);
const first = matches.next().value;

// Retain the subclass, overrides, named backreferences and a nonzero sticky cursor.
class Token extends RegExp {
    calls = 0;
    exec(subject) { this.calls++; return super.exec(subject); }
}
const token = new Token(String.raw`(?<key>\p{Letter}+):\k<key>(?=;|$)`, "diuy");
const input = "π:Π;é:É";
const word = token.exec(input);
token.lastIndex++;
const consonants = /[\p{ASCII}&&[\p{Letter}--[aeiouAEIOU]]]+/gv;
const escaped = new RegExp(RegExp.escape("a-b / []") + "$", "u");
const digits = /(?<=#)(\d+)(?!\d)/gu;
const text = String.fromCodePoint(0x1f680, 0x65, 0x301, 0xdf);
const malformed = String.fromCharCode(0xd800) + text + "\udfff";
first.groups.n === "a" && word.groups.key === "π" && token.lastIndex === 4;
