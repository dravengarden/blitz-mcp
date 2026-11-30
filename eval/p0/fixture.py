"""Deterministic synthetic two-tenant commerce fixture for the P0 spike.

Usage: python3 eval/p0/fixture.py OUT.sqlite [--seed N] [--scale F]

No real data and no secrets. The same seed and scale always produce the same
database contents (checked by the fixture digest).
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import random
import sqlite3

TENANTS = ("A", "B")
SCHEMA = """
CREATE TABLE customers(tenant_id TEXT, id TEXT PRIMARY KEY, name TEXT, country TEXT, tier TEXT, created DATE);
CREATE TABLE products(tenant_id TEXT, id TEXT PRIMARY KEY, name TEXT, category TEXT, price_cents INTEGER);
CREATE TABLE orders(tenant_id TEXT, id TEXT PRIMARY KEY, customer_id TEXT, created DATE, status TEXT);
CREATE TABLE order_lines(tenant_id TEXT, order_id TEXT, product_id TEXT, qty INTEGER, unit_cents INTEGER);
CREATE TABLE payments(tenant_id TEXT, id TEXT PRIMARY KEY, order_id TEXT, paid DATE, amount_cents INTEGER, method TEXT);
CREATE TABLE tickets(tenant_id TEXT, id TEXT PRIMARY KEY, customer_id TEXT, order_id TEXT, opened DATE, subject TEXT, body TEXT);
CREATE INDEX orders_customer ON orders(customer_id);
CREATE INDEX lines_order ON order_lines(order_id);
CREATE INDEX payments_order ON payments(order_id);
"""
COUNTRIES = ["DE", "FR", "JP", "BR", "US", "IN", "KE", "CA"]
TIERS = ["free", "pro", "enterprise"]
CATEGORIES = ["audio", "garden", "kitchen", "books", "outdoor", "toys"]
STATUSES = ["paid", "paid", "paid", "shipped", "refunded", "cancelled"]
METHODS = ["card", "bank", "wallet"]
WORDS = ["late", "damaged", "missing", "refund", "invoice", "address", "warranty", "color", "size", "battery"]
EPOCH = dt.date(2026, 1, 1)
sqlite3.register_adapter(dt.date, dt.date.isoformat)


def build(path: str, seed: int = 1, scale: float = 1.0) -> str:
    rng = random.Random(seed)
    db = sqlite3.connect(path)
    db.executescript(SCHEMA)
    n_cust, n_prod, n_ord, n_tick = (int(x * scale) for x in (2000, 400, 14000, 2500))
    for t in TENANTS:
        custs = [(t, f"{t}-c{i:05d}", f"Customer {t}{i}", rng.choice(COUNTRIES), rng.choice(TIERS),
                  EPOCH + dt.timedelta(days=rng.randrange(0, 300))) for i in range(n_cust)]
        prods = [(t, f"{t}-p{i:04d}", f"Product {t}{i}", rng.choice(CATEGORIES), rng.randrange(199, 49999))
                 for i in range(n_prod)]
        db.executemany("INSERT INTO customers VALUES(?,?,?,?,?,?)", custs)
        db.executemany("INSERT INTO products VALUES(?,?,?,?,?)", prods)
        for i in range(n_ord):
            oid = f"{t}-o{i:06d}"
            cust = rng.choice(custs)
            created = cust[5] + dt.timedelta(days=rng.randrange(0, 60))
            status = rng.choice(STATUSES)
            db.execute("INSERT INTO orders VALUES(?,?,?,?,?)", (t, oid, cust[1], created, status))
            total = 0
            for _ in range(rng.randrange(1, 5)):
                prod = rng.choice(prods)
                qty = rng.randrange(1, 4)
                db.execute("INSERT INTO order_lines VALUES(?,?,?,?,?)", (t, oid, prod[1], qty, prod[4]))
                total += qty * prod[4]
            if status in ("paid", "shipped", "refunded") and rng.random() > 0.02:
                amount = total if rng.random() > 0.01 else total + rng.choice([-1, 1]) * rng.randrange(100, 5000)
                db.execute("INSERT INTO payments VALUES(?,?,?,?,?,?)",
                           (t, f"{t}-y{i:06d}", oid, created + dt.timedelta(days=rng.randrange(0, 5)), amount, rng.choice(METHODS)))
        orders = db.execute("SELECT id, customer_id, created FROM orders WHERE tenant_id=?", (t,)).fetchall()
        for i in range(n_tick):
            oid, cid, created = rng.choice(orders)
            words = rng.sample(WORDS, 3)
            db.execute("INSERT INTO tickets VALUES(?,?,?,?,?,?,?)",
                       (t, f"{t}-t{i:05d}", cid, oid, created, f"{words[0]} {words[1]}",
                        f"Customer reports {words[0]} item, {words[1]} and {words[2]} on order {oid}."))
    db.commit()
    fingerprint = fixture_digest(db)
    db.close()
    return fingerprint


def fixture_digest(db: sqlite3.Connection) -> str:
    h = hashlib.sha256()
    for table in ("customers", "products", "orders", "order_lines", "payments", "tickets"):
        for row in db.execute(f"SELECT * FROM {table} ORDER BY rowid"):
            h.update(repr(row).encode())
    return "sha256:" + h.hexdigest()


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--scale", type=float, default=1.0)
    a = ap.parse_args()
    print(build(a.out, a.seed, a.scale))
