(module
  (type $cell (struct (field (mut i32))))
  (import "app" "input" (global $input externref))
  (global $cell (export "cell") (ref $cell)
    (struct.new $cell
      (i32.const 7)))
  (func (export "load") (result i32)
    (struct.get $cell 0
      (global.get $cell)))
  (func (export "edit")
    (struct.set $cell 0
      (ref.cast (ref $cell)
        (any.convert_extern
          (global.get $input)))
      (i32.const 99))))
