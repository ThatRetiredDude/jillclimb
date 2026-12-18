// Each append preserves the empty string's digest but changes the length.
const step = "\u25ae\u2c3e";
let text = "";
for (let i = 0; i < 512; ++i) text += step;
const tail = text + "!";
const prefix = length => step.repeat(length);
text.length === 1024 && tail.length === 1025;
