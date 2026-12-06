#![forbid(unsafe_code)]
#![cfg(test)]
use std::convert::Infallible;

use policy::{Budget, Fault, Host, Limit, Policy, Resource};

struct TestHost(bool);

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0
    }
}

/// Every quota has a finite default, an independent override, and inclusive bounds.
#[test]
fn all_boundaries() {
    let host = TestHost(false);
    for &resource in Resource::ALL {
        let mut policy = Policy::default();
        let Limit::Finite(bound) = policy.limit(resource) else {
            panic!("missing finite default");
        };
        let mut budget = Budget::new(&policy);
        budget.charge(&host, resource, bound).unwrap();
        assert_eq!(
            budget.charge(&host, resource, 1),
            Err(Fault::Exhausted(resource))
        );
        assert_eq!(budget.used(resource), bound);
        assert_eq!(
            budget.charge(&host, Resource::Fuel, 0),
            Err(Fault::Exhausted(resource))
        );
        policy.set(resource, Limit::Unlimited);
        Budget::new(&policy)
            .charge(&host, resource, bound + 1)
            .unwrap();

        let mut trusted = Policy::permissive();
        assert_eq!(trusted.limit(resource), Limit::Unlimited);
        trusted.set(resource, Limit::Finite(0));
        for &other in Resource::ALL {
            if resource != other {
                assert_eq!(policy.limit(other), Policy::default().limit(other));
                assert_eq!(trusted.limit(other), Limit::Unlimited);
            }
        }
        let mut budget = Budget::new(&trusted);
        budget.charge(&host, resource, 0).unwrap();
        assert_eq!(
            budget.charge(&host, resource, 1),
            Err(Fault::Exhausted(resource))
        );
    }
}

/// Cancellation still latches with all quotas removed. Only live gauges can be refunded.
#[test]
fn cancellation_and_cleanup() {
    let active = TestHost(false);
    for &resource in Resource::ALL {
        let mut budget = Budget::new(&Policy::permissive());
        budget.charge(&active, resource, 1).unwrap();
        if resource.is_live() {
            assert_eq!(budget.check(&TestHost(true)), Err(Fault::Cancelled));
            budget.release::<Infallible>(resource, 1).unwrap();
            assert_eq!(budget.used(resource), 0);
            assert_eq!(budget.check(&active), Err(Fault::Cancelled));
        } else {
            assert_eq!(
                budget.release::<Infallible>(resource, 1),
                Err(Fault::InvalidState)
            );
            assert_eq!(budget.used(resource), 1);
            assert_eq!(budget.check(&active), Err(Fault::InvalidState));
        }
    }
}

/// Overflow and invalid releases never wrap counters, even without optional limits.
#[test]
fn representation_bounds() {
    let active = TestHost(false);
    let mut budget = Budget::new(&Policy::permissive());
    budget.charge(&active, Resource::Fuel, usize::MAX).unwrap();
    assert_eq!(
        budget.charge(&active, Resource::Fuel, 1),
        Err(Fault::Overflow)
    );
    assert_eq!(budget.used(Resource::Fuel), usize::MAX);
    let mut budget = Budget::new(&Policy::permissive());
    assert_eq!(
        budget.release::<Infallible>(Resource::Frames, 1),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Frames), 0);
}

/// Only reservations still owned by a guard are refunded during unwinding.
#[test]
fn nested_reservations() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    let mut budget = Budget::new(&Policy::default());
    {
        let mut outer = budget.reserve(&host, bytes, 2).unwrap();
        outer.reserve(&host, bytes, 5).unwrap().keep();
        let mut inner = outer.reserve(&host, bytes, 3).unwrap();
        assert_eq!(inner.used(bytes), 10);
        inner.charge(&host, Resource::Fuel, 12).unwrap();
        assert_eq!(
            inner.release::<Infallible>(bytes, 6),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(budget.used(bytes), 5);
    assert_eq!(budget.used(Resource::Fuel), 12);
    budget.release::<Infallible>(bytes, 5).unwrap();
    assert_eq!(budget.used(bytes), 0);
    assert_eq!(budget.check(&host), Err(Fault::InvalidState));
}
