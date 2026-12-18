const overflow = (1n << 1024n) - (1n << 970n);
Number(overflow - 1n) === Number.MAX_VALUE && Number(overflow) === Infinity
  && overflow < Infinity && -overflow > -Infinity;
