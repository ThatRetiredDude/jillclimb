const lines=load("last").split(/\r?\n/);
text(lines.filter(x=>x.includes("deferred")).slice(0,15));
