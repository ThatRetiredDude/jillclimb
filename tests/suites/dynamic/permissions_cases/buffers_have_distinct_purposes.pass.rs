//@ check-pass
use jillclimb_guest_source::DynamicHost;
use jillclimb_image_storage::ImageHost;
fn movable(_: impl Future + Send) {}
fn source(host: &impl DynamicHost) { movable(host.source_buffer(1)); }
fn image(host: &impl ImageHost) { movable(host.bytecode_buffer(1)); }
pub fn request(bytes: &impl DynamicHost, code: &impl ImageHost) {
    source(bytes);
    image(code);
}
