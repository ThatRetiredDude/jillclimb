//@ check-fail
//@ diagnostic-span: 16..41
use jillclimb_function_builtin::{MetadataStep, ReadMetadata};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

pub async fn copy<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, target: ObjectId, kind: ObjectKind
) -> Result<(), Fault<H::Error>> {
    let read = ReadMetadata::new(target)?;
    //~^ ERROR E0061
    if let MetadataStep::Ready(fields) =
        read.advance(host, budget, heap, Value::Undefined).await?
    {
        // publish
        fields.copy(kind, None).await?;
    }
    Ok(())
}
