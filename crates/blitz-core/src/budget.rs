//! Run budgets: permanent call debits and row/byte reservations.
//!
//! Every dispatch permanently debits one call. Rows and bytes are reserved
//! before dispatch so concurrent calls cannot overspend; actual streamed
//! amounts are debited permanently and only the unused part of a reservation
//! is refunded, and only with completion evidence. A reservation whose host
//! was lost stays held until backend expiry is proven.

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

#[derive(Debug)]
pub struct RunBudget {
    calls_left: u64,
    rows_left: u64,
    bytes_left: u64,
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
            rows_left: rows,
            bytes_left: bytes,
            next: 1,
            held: Default::default(),
        }
    }

    pub fn remaining(&self) -> (u64, u64, u64) {
        (self.calls_left, self.rows_left, self.bytes_left)
    }

    /// Debit one call permanently and reserve rows/bytes for it.
    pub fn dispatch(&mut self, rows: u64, bytes: u64) -> Result<Reservation, BudgetError> {
        if self.calls_left == 0 {
            return Err(BudgetError::Calls);
        }
        if rows > self.rows_left {
            return Err(BudgetError::Rows);
        }
        if bytes > self.bytes_left {
            return Err(BudgetError::Bytes);
        }
        self.calls_left -= 1;
        self.rows_left -= rows;
        self.bytes_left -= bytes;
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
        if h.used_rows + rows > h.rows || h.used_bytes + bytes > h.bytes {
            return Err(BudgetError::Exceeded);
        }
        h.used_rows += rows;
        h.used_bytes += bytes;
        Ok(())
    }

    /// Completion evidence: refund only the unused part. A reservation can be
    /// settled once; a second settle is refused, so it is never spent twice.
    pub fn complete(&mut self, r: Reservation) -> Result<(), BudgetError> {
        let h = self
            .held
            .remove(&r.0)
            .ok_or(BudgetError::UnknownReservation)?;
        self.rows_left = self.rows_left.saturating_add(h.rows - h.used_rows);
        self.bytes_left = self.bytes_left.saturating_add(h.bytes - h.used_bytes);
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

    /// Settle with observed usage, exactly once. Usage within the
    /// reservation is debited and the rest refunded. Usage beyond it is
    /// charged against the remaining aggregate capacity as well (saturating
    /// at zero, which closes further admission for that dimension), so
    /// capacity already consumed can never be spent again. Returns the
    /// (rows, bytes) actually charged.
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
        let charge = |reserved: u64, used: u64, left: &mut u64| {
            if used <= reserved {
                *left = left.saturating_add(reserved - used);
            } else {
                *left = left.saturating_sub(used - reserved);
            }
            used
        };
        let r_rows = charge(h.rows, used_rows, &mut self.rows_left);
        let r_bytes = charge(h.bytes, used_bytes, &mut self.bytes_left);
        Ok((r_rows, r_bytes))
    }

    /// Settle conservatively without usage evidence: the whole reservation
    /// stays consumed.
    pub fn forfeit(&mut self, r: Reservation) -> Result<(), BudgetError> {
        self.held
            .remove(&r.0)
            .map(|_| ())
            .ok_or(BudgetError::UnknownReservation)
    }
}
