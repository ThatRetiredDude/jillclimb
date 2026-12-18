const s = String.fromCodePoint(0x1f600, 0xd800);
const text = String.raw({ raw: [s, "Iö"] }, "\0");
const parts = text.replaceAll("\0", ":").split(":");
parts[0].concat(parts[1].toLocaleLowerCase("tr").normalize("NFD"));
