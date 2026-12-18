// Preserve forward and backward references to colliding capture names.
const indexedNames = /^\k<tail>(?<aa>a)(?<bb>b)(?<dd>c)(?<tail>d)\k<bb>\k<tail>$/d;
const lookup = input => indexedNames.exec(input);
lookup("abcdbd").groups.aa === "a";
