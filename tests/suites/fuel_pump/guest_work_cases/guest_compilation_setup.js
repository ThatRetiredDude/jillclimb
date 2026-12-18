const comment = "/*" + "x".repeat(12288) + "*/";
const text = comment + "42";
const body = comment + "return '💡\uD800' + x;";
