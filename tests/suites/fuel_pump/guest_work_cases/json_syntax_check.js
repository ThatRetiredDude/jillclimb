try {
  JSON.parse(bad, () => {
    ++visits;
  });
} catch (e) {
  rejected = e instanceof SyntaxError
    && e.message === "invalid JSON at byte 8201";
}
rejected && visits === 0 && JSON.parse("42") === 42;
