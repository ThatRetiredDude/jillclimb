// Neither a hit nor a miss should evaluate another key as a floating operand.
slot.value = 1.5;
slot.value = 2.5;
slot.value === 2.5;
