const retained = new Uint8Array(block)[0] === 7;
reopen(block);
retained && block.detached;
