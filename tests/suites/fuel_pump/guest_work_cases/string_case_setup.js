const unchanged = "a".repeat(8192), accents = "\u0301".repeat(8192);
const word = "AΣ" + accents, expected = "aς" + accents;
const sharp = "ß".repeat(4096);
