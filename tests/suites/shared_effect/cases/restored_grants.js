var block = new SharedArrayBuffer(8), cells = new Int32Array(block);
cells[0] = 73;
var xor = false;
var join = (f => () => f(null, block))(joinBlock);
joinBlock;
