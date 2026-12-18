let calls = 0;
function pick(flag) {
  try {
    return flag ? 0x1_0000_0001n : 2n;
  } finally {
    ++calls;
  }
}
pick(true) === 4294967297n && pick(false) === 2n && calls === 2;
