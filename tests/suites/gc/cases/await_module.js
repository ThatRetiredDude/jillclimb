const token = {};
const first = replaceRows(token);
if (await first !== token) throw new Error("lost module binding");
