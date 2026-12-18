// Reconstruct the windows independently, including the lone surrogate.
first === block + marker && last === marker + block
  && middle === pair.repeat(n / 2 - 1) + marker + pair.repeat(n / 2);
