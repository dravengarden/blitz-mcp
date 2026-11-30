use blitz_core::budget::{BudgetError, RunBudget};

#[test]
fn dispatch_debits_calls_permanently() {
    let mut b = RunBudget::new(2, 100, 1000);
    let r = b.dispatch(0, 0).unwrap();
    b.complete(r).unwrap();
    b.dispatch(0, 0).unwrap();
    assert_eq!(b.dispatch(0, 0), Err(BudgetError::Calls));
}

#[test]
fn concurrent_reservations_cannot_overspend() {
    let mut b = RunBudget::new(10, 100, 1000);
    let _a = b.dispatch(60, 500).unwrap();
    assert_eq!(b.dispatch(60, 10), Err(BudgetError::Rows));
    assert_eq!(b.dispatch(10, 600), Err(BudgetError::Bytes));
}

#[test]
fn only_unused_capacity_is_refunded() {
    let mut b = RunBudget::new(10, 100, 1000);
    let r = b.dispatch(50, 500).unwrap();
    b.consume(r, 20, 100).unwrap();
    assert_eq!(b.consume(r, 40, 0), Err(BudgetError::Exceeded));
    b.complete(r).unwrap();
    assert_eq!(b.remaining(), (9, 80, 900));
}

#[test]
fn lost_host_holds_capacity_and_a_reservation_settles_once() {
    let mut b = RunBudget::new(10, 100, 1000);
    let r = b.dispatch(50, 500).unwrap();
    b.host_lost(r).unwrap();
    assert_eq!(b.remaining(), (9, 50, 500));
    b.expired(r).unwrap();
    assert_eq!(b.remaining(), (9, 100, 1000));
    assert_eq!(b.complete(r), Err(BudgetError::UnknownReservation));
    assert_eq!(b.remaining(), (9, 100, 1000));
}

#[test]
fn settle_debits_usage_and_overruns_conservatively() {
    let mut b = RunBudget::new(10, 100, 1000);
    let r = b.dispatch(50, 500).unwrap();
    assert_eq!(b.settle(r, 10, 100), Ok((10, 100)));
    assert_eq!(b.remaining(), (9, 90, 900));
    let r = b.dispatch(50, 500).unwrap();
    assert_eq!(b.settle(r, 60, 10), Ok((50, 500)));
    assert_eq!(b.remaining(), (8, 40, 400));
}
