const VALIDATE = 0, PARSE = 1, IMPORT_COUNT = 2, RESERVED = 41;
const BIND = 99, DEPTH = 140, ABANDON = 141;
const ALIAS_IF_TRUNCATED = 0x10000 + DEPTH;
const INVALID_MODULE = -1, INVALID_ARGUMENT = -4;
const bad = new Uint8Array(),
  ok = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
probe(BIND, probe) === 0
  && probe(VALIDATE, bad) === 0 && probe(PARSE, bad) === INVALID_MODULE
  && probe(RESERVED) === INVALID_ARGUMENT
  && probe(ALIAS_IF_TRUNCATED) === INVALID_ARGUMENT
  && probe(ABANDON, 1) === INVALID_ARGUMENT && probe(DEPTH) === 0
  && probe(VALIDATE, ok) === 1 && probe(IMPORT_COUNT, probe(PARSE, ok)) === 0;
