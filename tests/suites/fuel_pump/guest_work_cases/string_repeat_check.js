const result = word.repeat(8192);
result.length === 24576 && result.endsWith(word)
  && result === word.repeat(8192);
