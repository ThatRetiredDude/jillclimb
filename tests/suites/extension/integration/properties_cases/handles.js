// Only the host roots keep the nested object and its keys live after this call.
inspect.call({ child: { slot: 1, [Symbol("slot")]: 2 } });
