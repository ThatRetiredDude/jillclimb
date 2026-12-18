// Reusing validation results must not merge objects, names or lastIndex.
let revoked = false;
try {
  wrapped();
} catch (error) {
  revoked = error instanceof TypeError;
}
revoked && readers[0]() + readers[1]() === 42
  && raw[1] !== raw[2] && raw.every(JSON.isRawJSON)
  && JSON.stringify(raw) === "[7,\"ok\",\"ok\"]"
  && unit.test("x") && patterns[0].lastIndex === 2
  && patterns[1].lastIndex === 0 && patterns[1].sticky
  && patterns[2].test("AB") && patterns[3].unicode && patterns[4].unicodeSets;
