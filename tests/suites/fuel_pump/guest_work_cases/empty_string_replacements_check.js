input.replaceAll("", template) === input
  && input.replaceAll("", template + "💡") === "💡x".repeat(128) + "💡";
