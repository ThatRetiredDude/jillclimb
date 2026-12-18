(module
  (type $chars (array (mut i16)))
  (import "wasm:js-string" "fromCharCodeArray" (func $read (param (ref null $chars) i32 i32) (result (ref extern))))
  (import "wasm:js-string" "intoCharCodeArray" (func $write (param externref (ref null $chars) i32) (result i32)))
  (global $text (ref $chars)
    (array.new_default $chars
      (i32.const 4)))
  (func (export "read") (param i32 i32) (result externref)
    (call $read
      (global.get $text)
      (local.get 0)
      (local.get 1)))
  (func (export "write") (param externref i32) (result i32)
    (call $write
      (local.get 0)
      (global.get $text)
      (local.get 1))))
