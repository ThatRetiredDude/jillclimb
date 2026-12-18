var block = new SharedArrayBuffer(9, { maxByteLength: 15 }),
  bytes = new Uint8Array(block);
bytes.setFromHex("102030405060708090");
