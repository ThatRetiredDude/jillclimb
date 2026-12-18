const rows = "[".repeat(1536) + "0" + "]".repeat(1536);
const list = "[0," + "null,".repeat(1536) + "true]";
const tree = JSON.parse(rows);
