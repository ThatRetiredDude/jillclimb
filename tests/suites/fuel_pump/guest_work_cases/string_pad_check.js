const left = "x".padStart(16384, filler), right = "x".padEnd(16384, filler);
calls === 2 && left.endsWith("\ud83dx") && right.endsWith("\ud83d");
