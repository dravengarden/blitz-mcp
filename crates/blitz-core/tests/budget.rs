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
    // An overrun is charged in full against the aggregate too.
    let r = b.dispatch(10, 100).unwrap();
    assert_eq!(b.settle(r, 80, 10), Ok((80, 10)));
    assert_eq!(b.remaining(), (8, 10, 890));
    // Charging beyond what is left saturates at zero.
    let r = b.dispatch(5, 10).unwrap();
    assert_eq!(b.settle(r, 1000, 0), Ok((1000, 0)));
    assert_eq!(b.remaining().1, 0);
    let r = b.dispatch(0, 10).unwrap();
    b.forfeit(r).unwrap();
    assert_eq!(b.remaining(), (6, 0, 880));
}

#[test]
fn overrun_debt_survives_concurrent_refunds() {
    // 100 rows, two reservations of 50: the first uses 100, the second 0.
    let mut b = RunBudget::new(10, 100, 1000);
    let a = b.dispatch(50, 10).unwrap();
    let c = b.dispatch(50, 10).unwrap();
    assert_eq!(b.settle(a, 100, 0), Ok((100, 0)));
    assert_eq!(b.debt().0, 50);
    b.settle(c, 0, 0).unwrap();
    // The second refund pays the debt; no consumed row becomes free again.
    assert_eq!(b.remaining().1, 0);
    assert_eq!(b.debt().0, 0);
}

#[test]
fn streamed_consumption_rejects_overflow() {
    let mut b = RunBudget::new(1, u64::MAX, u64::MAX);
    let r = b.dispatch(u64::MAX, u64::MAX).unwrap();
    assert_eq!(b.consume(r, u64::MAX, 0), Ok(()));
    // One more row overflows; saturation would have accepted it.
    assert_eq!(b.consume(r, 1, 0), Err(BudgetError::Exceeded));
    assert_eq!(b.consume(r, 0, u64::MAX), Ok(()));
    assert_eq!(b.consume(r, 0, 1), Err(BudgetError::Exceeded));
}
