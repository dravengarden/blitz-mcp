//! Run budgets: permanent call debits and row/byte reservations.
//!
//! Every dispatch permanently debits one call. Rows and bytes are reserved
//! before dispatch so concurrent calls cannot overspend; actual usage is
//! debited permanently and only the unused part of a reservation is
//! refunded, and only with completion evidence. Usage beyond a reservation
//! is charged against free capacity, and any excess that free capacity
//! cannot cover is carried as debt that later refunds pay off first, so
//! consumed capacity is never made available again.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetError {
    Calls,
    Rows,
    Bytes,
    UnknownReservation,
    Exceeded,
}

#[derive(Debug)]
struct Held {
    rows: u64,
    bytes: u64,
    used_rows: u64,
    used_bytes: u64,
}

/// Free capacity of one dimension plus uncovered overrun debt.
#[derive(Debug, Default, Clone, Copy)]
struct Pool {
    free: u64,
    debt: u64,
}

impl Pool {
    fn take(&mut self, n: u64) -> bool {
        if n > self.free {
            return false;
        }
        self.free -= n;
        true
    }

    /// Return `n` units; outstanding debt is paid first.
    fn refund(&mut self, n: u64) {
        let pay = n.min(self.debt);
        self.debt -= pay;
        self.free = self.free.saturating_add(n - pay);
    }

    /// Charge `n` units beyond a reservation.
    fn overrun(&mut self, n: u64) {
        let covered = n.min(self.free);
        self.free -= covered;
        self.debt = self.debt.saturating_add(n - covered);
    }

    /// Settle a reservation of `reserved` with actual `used`.
    fn settle(&mut self, reserved: u64, used: u64) {
        if used <= reserved {
            self.refund(reserved - used);
        } else {
            self.overrun(used - reserved);
        }
    }
}

#[derive(Debug)]
pub struct RunBudget {
    calls_left: u64,
    rows: Pool,
    bytes: Pool,
    next: u64,
    held: std::collections::BTreeMap<u64, Held>,
}

/// Opaque handle for one reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reservation(u64);

impl RunBudget {
    pub fn new(calls: u64, rows: u64, bytes: u64) -> Self {
        Self {
            calls_left: calls,
            rows: Pool {
                free: rows,
                debt: 0,
            },
            bytes: Pool {
                free: bytes,
                debt: 0,
            },
            next: 1,
            held: Default::default(),
        }
    }

    /// (calls, free rows, free bytes).
    pub fn remaining(&self) -> (u64, u64, u64) {
        (self.calls_left, self.rows.free, self.bytes.free)
    }

    /// Outstanding overrun debt (rows, bytes).
    pub fn debt(&self) -> (u64, u64) {
        (self.rows.debt, self.bytes.debt)
    }

    /// Debit one call permanently and reserve rows/bytes for it.
    pub fn dispatch(&mut self, rows: u64, bytes: u64) -> Result<Reservation, BudgetError> {
        if self.calls_left == 0 {
            return Err(BudgetError::Calls);
        }
        if rows > self.rows.free {
            return Err(BudgetError::Rows);
        }
        if bytes > self.bytes.free {
            return Err(BudgetError::Bytes);
        }
        self.calls_left -= 1;
        self.rows.take(rows);
        self.bytes.take(bytes);
        let id = self.next;
        self.next += 1;
        self.held.insert(
            id,
            Held {
                rows,
                bytes,
                used_rows: 0,
                used_bytes: 0,
            },
        );
        Ok(Reservation(id))
    }

    /// Account streamed output against a reservation before buffering it.
    pub fn consume(&mut self, r: Reservation, rows: u64, bytes: u64) -> Result<(), BudgetError> {
        let h = self
            .held
            .get_mut(&r.0)
            .ok_or(BudgetError::UnknownReservation)?;
        // Checked, not saturating: an increment that overflows can never fit
        // the reservation (saturation would pin a u64::MAX reservation open).
        let (Some(nr), Some(nb)) = (
            h.used_rows.checked_add(rows),
            h.used_bytes.checked_add(bytes),
        ) else {
            return Err(BudgetError::Exceeded);
        };
        if nr > h.rows || nb > h.bytes {
            return Err(BudgetError::Exceeded);
        }
        h.used_rows = nr;
        h.used_bytes = nb;
        Ok(())
    }

    /// Completion evidence: refund only the unused part. A reservation can be
    /// settled once; a second settle is refused, so it is never spent twice.
    pub fn complete(&mut self, r: Reservation) -> Result<(), BudgetError> {
        let h = self
            .held
            .remove(&r.0)
            .ok_or(BudgetError::UnknownReservation)?;
        self.rows.refund(h.rows - h.used_rows);
        self.bytes.refund(h.bytes - h.used_bytes);
        Ok(())
    }

    /// Host lost without completion evidence: keep the full reservation held
    /// (nothing refunded) until [`RunBudget::expired`] proves backend expiry.
    pub fn host_lost(&self, r: Reservation) -> Result<(), BudgetError> {
        self.held
            .get(&r.0)
            .map(|_| ())
            .ok_or(BudgetError::UnknownReservation)
    }

    /// Backend expiry proven: refund the unused part, like completion.
    pub fn expired(&mut self, r: Reservation) -> Result<(), BudgetError> {
        self.complete(r)
    }

    /// Settle with observed usage, exactly once. Returns the (rows, bytes)
    /// charged, which may exceed the reservation.
    pub fn settle(
        &mut self,
        r: Reservation,
        rows: u64,
        bytes: u64,
    ) -> Result<(u64, u64), BudgetError> {
        let h = self
            .held
            .remove(&r.0)
            .ok_or(BudgetError::UnknownReservation)?;
        let used_rows = h.used_rows.saturating_add(rows);
        let used_bytes = h.used_bytes.saturating_add(bytes);
        self.rows.settle(h.rows, used_rows);
        self.bytes.settle(h.bytes, used_bytes);
        Ok((used_rows, used_bytes))
    }

    /// Settle conservatively without usage evidence: the whole reservation
    /// stays consumed.
    pub fn forfeit(&mut self, r: Reservation) -> Result<(u64, u64), BudgetError> {
        self.held
            .remove(&r.0)
            .map(|h| (h.rows, h.bytes))
            .ok_or(BudgetError::UnknownReservation)
    }
}
