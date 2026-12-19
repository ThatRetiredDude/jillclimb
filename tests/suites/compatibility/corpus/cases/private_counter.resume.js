// Read the saved zero and advance through both restored private functions.
counter.current === 0n && counter.next() === 1n && counter.current === 1n;
