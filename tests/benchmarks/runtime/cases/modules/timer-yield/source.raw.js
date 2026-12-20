text("before");
await yield_control();
await new Promise(resolve=>setTimeout(resolve,0));
text("after");
