const carry = 0xffffffffffffffffn + 1n;
(carry ^ -1n) === -0x10000000000000001n
  && (carry ^ -carry) === -0x20000000000000000n;
