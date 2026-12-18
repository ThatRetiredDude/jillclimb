// These option combinations have distinct packed tokens. Save the guest's
// own resolved options so the check doesn't rely on a newer locale database.
const formats = [
    new Intl.DisplayNames("ar", {type: "language", style: "short"}),
    new Intl.DisplayNames("es", {type: "language", languageDisplay: "standard"}),
    new Intl.DisplayNames("fr", {type: "script", style: "narrow", fallback: "none"}),
    new Intl.DisplayNames("en-US", {type: "currency"}),
    new Intl.DisplayNames("en", {type: "calendar"}),
    new Intl.DisplayNames("en", {type: "dateTimeField"}),
    new Intl.ListFormat("en", {type: "unit", style: "short"}),
    new Intl.ListFormat("en", {style: "narrow"}),
    new Intl.Collator("en", {usage: "search"})
];
// An explicit option and a retained Unicode extension have different tags
// even when they select the same sort order.
for (const [locale, collation] of [
    ["ar", "compat"], ["si", "dict"], ["en", "emoji"], ["en", "eor"],
    ["de", "phonebk"], ["ln", "phonetic"], ["zh", "pinyin"], ["ko", "searchjl"],
    ["zh", "stroke"], ["es", "trad"], ["ja", "unihan"], ["zh", "zhuyin"]
]) {
    const explicit = new Intl.Collator(locale, {collation});
    const retained = new Intl.Collator(locale + "-u-co-" + collation);
    if (explicit.resolvedOptions().collation !== collation ||
        retained.resolvedOptions().collation !== collation) throw collation;
    formats.push(explicit, retained);
}
const options = () => JSON.stringify(formats.map(f => f.resolvedOptions()));
const expected = options();

// Save each segment iterator after one complete boundary, not one code unit.
const letters = new Intl.Segmenter("en").segment("áb")[Symbol.iterator]();
const sentences = new Intl.Segmenter("el", {granularity: "sentence"})
    .segment("Hello. Bye.")[Symbol.iterator]();
letters.next().value.segment.length === 2 && sentences.next().value.segment === "Hello. "
