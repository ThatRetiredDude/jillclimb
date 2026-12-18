var other = new SharedArrayBuffer(9, { maxByteLength: 15 }),
  alias = new Uint8Array(other);
alias.fill(255);
joinBlock(null, other) === other && inspect(null, other)
  && alias.toHex() === "102030405060708090";
