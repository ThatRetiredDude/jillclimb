b.validate();
return b.output.every(result => Number.isFinite(result.score));
