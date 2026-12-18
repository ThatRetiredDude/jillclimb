const part = "x".repeat(255) + "💡";
const broken = (part + "\ud800").repeat(64);
const fixed = (part + "\ufffd").repeat(64);
