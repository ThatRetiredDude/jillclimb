// Host setup retained an ArrayBuffer without a single saved program.
hostGlobal === globalThis && stored.byteLength === 64
  && new Uint8Array(stored).every(byte => byte === 0);
