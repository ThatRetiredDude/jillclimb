//! The callback index belongs to a single uninterrupted heap borrow.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only a successfully completed index exposes cached realms.
#[test]
fn lookup_needs_index() {
    check(
        include_str!("realm_clients_cases/lookup_needs_index.pass.rs"),
        include_str!("realm_clients_cases/lookup_needs_index.fail.rs"),
    );
}

/// Proxy revocation invalidates every cached realm along the target chain.
#[test]
fn revocation_requires_reindex() {
    check(
        include_str!("realm_clients_cases/lookup_needs_index.pass.rs"),
        include_str!("realm_clients_cases/revocation_requires_reindex.fail.rs"),
    );
}

/// Relinking a promise or await handler grants no proxy mutation rights.
#[test]
fn links_preserve_proxy_targets() {
    check(
        include_str!("realm_clients_cases/lookup_needs_index.pass.rs"),
        include_str!("realm_clients_cases/links_preserve_proxy_targets.fail.rs"),
    );
}

/// Ready reactions and thenables cannot bypass lookup of the selected callback.
#[test]
fn restore_needs_lookup() {
    check(
        include_str!("realm_clients_cases/restore_needs_lookup.pass.rs"),
        include_str!("realm_clients_cases/restore_needs_lookup.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/restore_needs_lookup.pass.rs"),
        include_str!("realm_clients_cases/restore_needs_lookup_2.fail.rs"),
    );
}

/// A saved realm cannot serve as its own evidence or be replayed for another job.
#[test]
fn saved_realm_is_opaque_and_consumed() {
    check(
        include_str!("realm_clients_cases/restore_needs_lookup.pass.rs"),
        include_str!("realm_clients_cases/saved_realm_is_opaque_and_consumed.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/restore_needs_lookup.pass.rs"),
        include_str!("realm_clients_cases/saved_realm_is_opaque_and_consumed_2.fail.rs"),
    );
}

/// Restore has no operation that activates only one private await handler.
#[test]
fn activation_needs_both_handlers() {
    check(
        include_str!("realm_clients_cases/lookup_needs_index.pass.rs"),
        include_str!("realm_clients_cases/activation_needs_both_handlers.fail.rs"),
    );
}

/// A restored queue must be relinked onto its own promise.
#[test]
fn queue_selects_its_owner() {
    check(
        include_str!("realm_clients_cases/queue_selects_its_owner.pass.rs"),
        include_str!("realm_clients_cases/queue_selects_its_owner.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/queue_selects_its_owner.pass.rs"),
        include_str!("realm_clients_cases/queue_selects_its_owner_2.fail.rs"),
    );
}

/// Restore must use a slot edit that carries the receiver's arena authority.
#[test]
fn provisional_links_need_a_live_edit() {
    check(
        include_str!("realm_clients_cases/provisional_links_need_a_live_edit.pass.rs"),
        include_str!("realm_clients_cases/provisional_links_need_a_live_edit.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/provisional_links_need_a_live_edit_2.pass.rs"),
        include_str!("realm_clients_cases/provisional_links_need_a_live_edit_2.fail.rs"),
    );
}

/// Retaining callback numbers cannot strand a live result in a restore-only phase.
#[test]
fn reservation_belongs_to_the_current_request() {
    check(
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request.pass.rs"),
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request.pass.rs"),
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request_3.pass.rs"),
        include_str!("realm_clients_cases/reservation_belongs_to_the_current_request_3.fail.rs"),
    );
}

/// A live commit stages the current destination and permits
/// only operations that preserve the identity in the resolving pair.
#[test]
fn live_update_keeps_its_owner() {
    check(
        include_str!("realm_clients_cases/live_update_keeps_its_owner.pass.rs"),
        include_str!("realm_clients_cases/live_update_keeps_its_owner.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/live_update_keeps_its_owner.pass.rs"),
        include_str!("realm_clients_cases/live_update_keeps_its_owner_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/live_update_keeps_its_owner.pass.rs"),
        include_str!("realm_clients_cases/live_update_keeps_its_owner_3.fail.rs"),
    );
}

/// No independently supplied destination survives a live load.
#[test]
fn load_uses_the_edited_promise() {
    check(
        include_str!("realm_clients_cases/load_uses_the_edited_promise.pass.rs"),
        include_str!("realm_clients_cases/load_uses_the_edited_promise.fail.rs"),
    );
}

/// Live generator editors admit transitions, never a copied replacement queue.
#[test]
fn generator_state_is_private() {
    check(
        include_str!("realm_clients_cases/generator_state_is_private.pass.rs"),
        include_str!("realm_clients_cases/generator_state_is_private.fail.rs"),
    );
}

/// A queue copied from the heap is not proof of decoding for its owner.
#[test]
fn queue_needs_admission() {
    check(
        include_str!("realm_clients_cases/queue_needs_admission.pass.rs"),
        include_str!("realm_clients_cases/queue_needs_admission.fail.rs"),
    );
}

/// Copied request links cannot cut a charged job out of the live queue.
#[test]
fn queue_view_cannot_pop() {
    check(
        include_str!("realm_clients_cases/queue_view_cannot_pop.pass.rs"),
        include_str!("realm_clients_cases/queue_view_cannot_pop.fail.rs"),
    );
}

/// Standalone mutation authority cannot survive a transfer into another FIFO.
#[test]
fn standalone_is_move_only() {
    check(
        include_str!("realm_clients_cases/standalone_is_move_only.pass.rs"),
        include_str!("realm_clients_cases/standalone_is_move_only.fail.rs"),
    );
}

/// A standalone service cannot duplicate links and pop a recycled slot.
#[test]
fn unit_key_cannot_issue_copyable_links() {
    check(
        include_str!("realm_clients_cases/unit_key_cannot_issue_copyable_links.pass.rs"),
        include_str!("realm_clients_cases/unit_key_cannot_issue_copyable_links.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/unit_key_cannot_issue_copyable_links_2.pass.rs"),
        include_str!("realm_clients_cases/unit_key_cannot_issue_copyable_links_2.fail.rs"),
    );
}

/// A caller cannot substitute its own copyable key on the heap's job service.
#[test]
fn copyable_queue_needs_heap_key() {
    check(
        include_str!("realm_clients_cases/copyable_queue_needs_heap_key.pass.rs"),
        include_str!("realm_clients_cases/copyable_queue_needs_heap_key.fail.rs"),
    );
}

/// A batch cannot return an independent failure after attaching a job.
#[test]
fn batch_publication_owns_the_last_action() {
    check(
        include_str!("realm_clients_cases/batch_publication_owns_the_last_action.pass.rs"),
        include_str!("realm_clients_cases/batch_publication_owns_the_last_action.fail.rs"),
    );
}

/// A heap queue cannot dequeue a job independently of its resolving pair.
#[test]
fn live_dispatch_cannot_take_a_resolver() {
    check(
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver.pass.rs"),
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver.pass.rs"),
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver.pass.rs"),
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver_3.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver.pass.rs"),
        include_str!("realm_clients_cases/live_dispatch_cannot_take_a_resolver_4.fail.rs"),
    );
}

/// A copied observation cannot take a resolver from a heap queue.
#[test]
fn detached_issue_requires_the_private_heap_key() {
    check(
        include_str!("realm_clients_cases/detached_issue_requires_the_private_heap_key.pass.rs"),
        include_str!("realm_clients_cases/detached_issue_requires_the_private_heap_key.fail.rs"),
    );
}

/// A bare resolving pair loses the callback and import delivery chosen before suspension.
#[test]
fn issuance_requires_the_selected_payload() {
    check(
        include_str!("realm_clients_cases/issuance_requires_the_selected_payload.pass.rs"),
        include_str!("realm_clients_cases/issuance_requires_the_selected_payload.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/issuance_requires_the_selected_payload.pass.rs"),
        include_str!("realm_clients_cases/issuance_requires_the_selected_payload_2.fail.rs"),
    );
}

/// A heap queue cannot activate reactions while leaving the owner pending.
#[test]
fn detached_settlement_cannot_publish() {
    check(
        include_str!("realm_clients_cases/detached_settlement_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_settlement_cannot_publish.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_settlement_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_settlement_cannot_publish_2.fail.rs"),
    );
}

/// A copied promise cannot enqueue a live load or redirect its delivery.
#[test]
fn detached_import_cannot_publish() {
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_3.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_4.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_5.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_6.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_7.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_import_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_import_cannot_publish_8.fail.rs"),
    );
}

/// Raw reactions and thenables require a standalone queue. Live queues
/// must publish the new links onto the promise that owns them.
#[test]
fn detached_enqueue_cannot_publish() {
    // A client cannot obtain an edit and supply unchecked adoption edges.
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish_2.fail.rs"),
    );
    // An edit cannot enqueue an await pair outside its issuing batch.
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish_3.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish_4.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish_5.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish.pass.rs"),
        include_str!("realm_clients_cases/detached_enqueue_cannot_publish_6.fail.rs"),
    );
}

/// The outcome used to select realms and check references cannot be replaced.
#[test]
fn settlement_keeps_the_selected_value() {
    check(
        include_str!("realm_clients_cases/settlement_keeps_the_selected_value.pass.rs"),
        include_str!("realm_clients_cases/settlement_keeps_the_selected_value.fail.rs"),
    );
}

/// A copied wait cannot spend a timeout reservation.
#[test]
fn detached_wake_cannot_refund_a_job() {
    check(
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job.pass.rs"),
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job.pass.rs"),
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job.pass.rs"),
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job_3.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job.pass.rs"),
        include_str!("realm_clients_cases/detached_wake_cannot_refund_a_job_4.fail.rs"),
    );
}

/// A waiter cannot select a different Promise from the one its resolver owns.
#[test]
fn wait_destination_belongs_to_resolver() {
    check(
        include_str!("realm_clients_cases/wait_destination_belongs_to_resolver.pass.rs"),
        include_str!("realm_clients_cases/wait_destination_belongs_to_resolver.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/wait_destination_belongs_to_resolver.pass.rs"),
        include_str!("realm_clients_cases/wait_destination_belongs_to_resolver_2.fail.rs"),
    );
}

/// A cursor cannot inspect a second arena or survive queue mutation.
#[test]
fn traversal_keeps_one_stationary_queue() {
    check(
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue.pass.rs"),
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue.pass.rs"),
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue.pass.rs"),
        include_str!("realm_clients_cases/traversal_keeps_one_stationary_queue_3.fail.rs"),
    );
}

/// One charge cannot publish two waiters or be retained after cancellation.
#[test]
fn waiter_consumes_its_job_reservation() {
    check(
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation.pass.rs"),
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation.pass.rs"),
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation.pass.rs"),
        include_str!("realm_clients_cases/waiter_consumes_its_job_reservation_3.fail.rs"),
    );
}

/// Staging queued resolving functions requires the whole selected delivery.
#[test]
fn callbacks_require_the_delivery() {
    check(
        include_str!("realm_clients_cases/callbacks_require_the_delivery.pass.rs"),
        include_str!("realm_clients_cases/callbacks_require_the_delivery.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/callbacks_require_the_delivery.pass.rs"),
        include_str!("realm_clients_cases/callbacks_require_the_delivery_2.fail.rs"),
    );
}

/// A fresh promise cannot take its destination or queue links from a copied state.
#[test]
fn promise_slot_is_assigned_by_the_heap() {
    check(
        include_str!("realm_clients_cases/promise_slot_is_assigned_by_the_heap.pass.rs"),
        include_str!("realm_clients_cases/promise_slot_is_assigned_by_the_heap.fail.rs"),
    );
}

/// A dependency stays borrowed until publication succeeds.
#[test]
fn dependency_publication_borrows_the_promise() {
    check(
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise.pass.rs"),
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise.pass.rs"),
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise.pass.rs"),
        include_str!("realm_clients_cases/dependency_publication_borrows_the_promise_3.fail.rs"),
    );
}

/// A heap loan with empty-arena authority cannot escape its staged payer.
#[test]
fn restore_loan_is_scoped() {
    check(
        include_str!("realm_clients_cases/restore_loan_is_scoped.pass.rs"),
        include_str!("realm_clients_cases/restore_loan_is_scoped.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/restore_loan_is_scoped.pass.rs"),
        include_str!("realm_clients_cases/restore_loan_is_scoped_2.fail.rs"),
    );
}

/// An embedder can move a live slot but cannot retain a copy for replay.
#[test]
fn job_slots_have_one_owner() {
    check(
        include_str!("realm_clients_cases/job_slots_have_one_owner.pass.rs"),
        include_str!("realm_clients_cases/job_slots_have_one_owner.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/job_slots_have_one_owner.pass.rs"),
        include_str!("realm_clients_cases/job_slots_have_one_owner_2.fail.rs"),
    );
}

/// Source capture must finish or be interrupted on the same queue.
#[test]
fn source_capture_cannot_exchange_queues() {
    check(
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues.pass.rs"),
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues.pass.rs"),
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues_2.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues.pass.rs"),
        include_str!("realm_clients_cases/source_capture_cannot_exchange_queues_3.fail.rs"),
    );
}

/// A live realm index can inspect proxy targets but cannot retarget them.
#[test]
fn index_preserves_proxy_targets() {
    check(
        include_str!("realm_clients_cases/index_preserves_proxy_targets.pass.rs"),
        include_str!("realm_clients_cases/index_preserves_proxy_targets.fail.rs"),
    );
}

/// An unbound queue plan can be inspected but cannot authorize a heap edit.
#[test]
fn raw_plan_cannot_bind_at_commit() {
    check(
        include_str!("realm_clients_cases/raw_plan.pass.rs"),
        include_str!("realm_clients_cases/raw_plan.fail.rs"),
    );
}

/// Inspection of a raw FIFO payload cannot authorize an issue.
#[test]
fn payload_cannot_release_callbacks() {
    check(
        include_str!("realm_clients_cases/raw_job.pass.rs"),
        include_str!("realm_clients_cases/raw_job.fail.rs"),
    );
}

/// A FIFO receipt keeps the job the queue selected.
#[test]
fn selection_keeps_its_job() {
    check(
        include_str!("realm_clients_cases/selected_job.pass.rs"),
        include_str!("realm_clients_cases/selected_job.fail.rs"),
    );
}

/// Dispatch keeps the selected promise, handlers and callback context together.
#[test]
fn dispatch_keeps_its_reaction() {
    check(
        include_str!("realm_clients_cases/reaction_promise.pass.rs"),
        include_str!("realm_clients_cases/reaction_promise.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/reaction_handlers.pass.rs"),
        include_str!("realm_clients_cases/reaction_handlers.fail.rs"),
    );
    check(
        include_str!("realm_clients_cases/reaction_context.pass.rs"),
        include_str!("realm_clients_cases/reaction_context.fail.rs"),
    );
}
