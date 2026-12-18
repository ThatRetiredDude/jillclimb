let parts = 48, text = "", halfway, valid = false;
try {
  for (let i = 0; i < parts; ++i) {
    text += String.fromCodePoint(65536 + i).repeat(1024);
    if (i + 1 === parts / 2) halfway = text;
  }
  valid = text.length === parts * 2048 && halfway.length === parts * 1024
    && halfway.codePointAt(halfway.length - 2) === 65535 + parts / 2;
  for (let i = 0; i < parts && valid; ++i) {
    valid = text.codePointAt(i * 2048) === 65536 + i
      && text.codePointAt((i + 1) * 2048 - 2) === 65536 + i;
  }
} catch {
  valid = false;
}
valid;
