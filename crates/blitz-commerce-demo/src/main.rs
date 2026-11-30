//! Demo Blitz MCP server over the synthetic commerce fixture
//! (`eval/p0/fixture.py`). Read-only, scoped to one tenant.
//!
//! Usage:
//!   blitz-commerce-demo --fixture FIXTURE.sqlite --manifest examples/commerce/manifest.json \
//!       [--tenant A] [--root RUN_ROOT]
//!
//! The SQLite connection is opened read-only; every query binds the tenant
//! scope; a progress handler interrupts queries at the call deadline, so a
//! failure is always settled (the query has stopped when the handler
//! returns). One usage counter per call accumulates every row and backend
//! byte read across all of its statements (including rows read but not
//! returned, such as a paginator's lookahead row) and is reported on success
//! and on every failure. Each fetched row is measured whole, as borrowed
//! cells, and checked against the call's reservation before any cell is
//! copied into host memory; a deterministic overrun is `result_too_large`.
//! This is a demo adapter, not a gated ReadScope adapter.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::types::ValueRef;

use blitz_core::ingress::{Canon, to_json};
use blitz_sandbox::broker::{
    CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope, Settlement,
};
use blitz_sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_server::BlitzServer;
use rmcp::ServiceExt;
use rusqlite::{Connection, OpenFlags, params_from_iter, types::Value as Sql};
use serde_json::{Map, Value, json};

const DEFAULT_LIMIT: i64 = 100;

struct Commerce {
    db: Mutex<Connection>,
    tenant: String,
}

/// A failure before any backend read.
fn fail(code: &str) -> HandlerError {
    Usage::default().fail(code)
}

/// Backend usage of one call, across all of its statements.
#[derive(Debug, Default, Clone, Copy)]
struct Usage {
    rows: u64,
    bytes: u64,
}

impl Usage {
    /// A failure settled with everything read so far.
    fn fail(&self, code: &str) -> HandlerError {
        HandlerError {
            code: code.into(),
            settlement: Settlement::Done {
                rows: self.rows,
                bytes: self.bytes,
            },
        }
    }

    fn output(&self, value: Value) -> Output {
        Output {
            value,
            rows: self.rows,
            bytes_read: self.bytes,
        }
    }
}

/// Backend bytes of one cell as read (before conversion), plus its column
/// name and JSON framing.
fn cell_bytes(column: &str, v: ValueRef<'_>) -> u64 {
    let raw = match v {
        ValueRef::Null => 4,
        ValueRef::Integer(n) => n.to_string().len(),
        ValueRef::Real(_) => 24,
        ValueRef::Text(t) | ValueRef::Blob(t) => t.len() + 2,
    };
    (column.len() + 4 + raw) as u64
}

/// Read operations this adapter serves.
const OPERATIONS: &[&str] = &[
    "customers.get",
    "customers.find",
    "products.find",
    "orders.find",
    "orders.count",
    "orders.get",
    "orders.lines",
    "payments.find",
    "tickets.search",
];

/// One filtered, paged query: `filters` are SQL fragments with one `?` each.
struct Find<'a> {
    table: &'a str,
    columns: &'a [&'a str],
    filters: Vec<(&'a str, Sql)>,
}

impl Commerce {
    /// Run one statement, accumulating its rows and bytes into `usage`
    /// (shared by every statement of the call). Every failure after the
    /// statement starts carries the call's whole usage so far.
    fn rows(
        &self,
        sql: &str,
        params: Vec<Sql>,
        columns: &[&str],
        ctx: &CallContext,
        usage: &mut Usage,
    ) -> Result<Vec<Value>, HandlerError> {
        let mut db = self.db.lock().map_err(|_| usage.fail("backend_error"))?;
        let deadline = ctx.deadline;
        // Interrupt the query at the call deadline (end-to-end, in-process).
        db.progress_handler(1000, Some(move || Instant::now() >= deadline))
            .map_err(|_| usage.fail("backend_error"))?;
        let result = Self::query(&db, sql, params, columns, ctx, usage);
        let _ = db.progress_handler(0, None::<fn() -> bool>);
        result
    }

    fn query(
        db: &Connection,
        sql: &str,
        params: Vec<Sql>,
        columns: &[&str],
        ctx: &CallContext,
        usage: &mut Usage,
    ) -> Result<Vec<Value>, HandlerError> {
        let mut stmt = db.prepare(sql).map_err(|_| usage.fail("backend_error"))?;
        let mut out = Vec::new();
        let mut rows = stmt
            .query(params_from_iter(params))
            .map_err(|_| usage.fail("deadline_exceeded"))?;
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    usage.rows += 1;
                    // Measure the whole fetched row as borrowed cells first,
                    // so every column is charged whatever fails later.
                    let mut cells = Vec::with_capacity(columns.len());
                    let mut unreadable = false;
                    for (i, c) in columns.iter().enumerate() {
                        match row.get_ref(i) {
                            Ok(cell) => {
                                usage.bytes = usage.bytes.saturating_add(cell_bytes(c, cell));
                                cells.push(cell);
                            }
                            Err(_) => unreadable = true,
                        }
                    }
                    if unreadable {
                        return Err(usage.fail("backend_error"));
                    }
                    // Enforce the reservation before copying anything: the
                    // overrun is a property of the data, not of capacity.
                    if usage.rows > ctx.max_rows || usage.bytes > ctx.max_bytes {
                        return Err(usage.fail("result_too_large"));
                    }
                    let mut obj = Map::new();
                    for (c, cell) in columns.iter().zip(cells) {
                        let v = match cell {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => json!(n),
                            ValueRef::Text(t) => match std::str::from_utf8(t) {
                                Ok(t) => json!(t),
                                Err(_) => return Err(usage.fail("backend_error")),
                            },
                            _ => return Err(usage.fail("backend_error")),
                        };
                        obj.insert((*c).to_owned(), v);
                    }
                    out.push(Value::Object(obj));
                }
                Ok(None) => return Ok(out),
                // Interrupted by the deadline: the query has stopped.
                Err(_) => return Err(usage.fail("deadline_exceeded")),
            }
        }
    }

    fn find(
        &self,
        f: Find<'_>,
        args: &Map<String, Value>,
        ctx: &CallContext,
        usage: &mut Usage,
    ) -> Result<Output, HandlerError> {
        // The page plus its lookahead row must fit the row reservation.
        // With a single granted row there is no room for a lookahead: page
        // one row at a time and offer a cursor whenever the page is full
        // (the next page may then be empty).
        let max_rows = i64::try_from(ctx.max_rows).unwrap_or(i64::MAX);
        let limit = args
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, 500)
            .min(max_rows.saturating_sub(1).max(1));
        let lookahead = limit < max_rows;
        let offset: i64 = match args.get("cursor").and_then(Value::as_str) {
            None => 0,
            Some(c) => c
                .strip_prefix('c')
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| fail("invalid_argument"))?,
        };
        let mut sql = format!(
            "SELECT {} FROM {} WHERE tenant_id = ?",
            f.columns.join(", "),
            f.table
        );
        let mut params = vec![Sql::Text(self.tenant.clone())];
        for (frag, v) in f.filters {
            sql.push_str(" AND ");
            sql.push_str(frag);
            params.push(v);
        }
        sql.push_str(" ORDER BY id LIMIT ? OFFSET ?");
        params.push(Sql::Integer(if lookahead { limit + 1 } else { limit }));
        params.push(Sql::Integer(offset));
        let mut items = self.rows(&sql, params, f.columns, ctx, usage)?;
        // The lookahead row is discarded here but stays in `usage`.
        let next = if items.len() as i64 > limit {
            items.truncate(limit as usize);
            Some(format!("c{}", offset + limit))
        } else if !lookahead && items.len() as i64 == limit {
            Some(format!("c{}", offset + limit))
        } else {
            None
        };
        Ok(usage.output(json!({"items": items, "next_cursor": next})))
    }
}

fn s(args: &Map<String, Value>, k: &str) -> Option<Sql> {
    args.get(k)
        .and_then(Value::as_str)
        .map(|v| Sql::Text(v.to_owned()))
}

const CUSTOMER: &[&str] = &["id", "name", "country", "tier", "created"];
const PRODUCT: &[&str] = &["id", "name", "category", "price_cents"];
const ORDER: &[&str] = &["id", "customer_id", "created", "status"];
const PAYMENT: &[&str] = &["id", "order_id", "paid", "amount_cents", "method"];
const TICKET: &[&str] = &["id", "customer_id", "order_id", "opened", "subject", "body"];

impl Commerce {
    fn tenant_scope(&self) -> String {
        format!("tenant:{}", self.tenant)
    }
}

impl Handler for Commerce {
    /// Every served read is granted within this server's single tenant
    /// scope, and only to a session whose grant covers that scope; anything
    /// else is not covered by the grant.
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        _: &Canon,
        _: Instant,
    ) -> Result<Scope, Refusal> {
        let tenant = self.tenant_scope();
        if !OPERATIONS.contains(&operation) || !grant.scopes.contains(&tenant) {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![tenant],
        })
    }

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        // Queries bind `self.tenant`; only run them under a decision that
        // admitted exactly that scope.
        if !ctx.scope.scopes.contains(&self.tenant_scope()) {
            return Err(fail("permission_denied"));
        }
        let Value::Object(args) = to_json(arguments) else {
            return Err(fail("invalid_argument"));
        };
        let usage = &mut Usage::default();
        let opt = |pairs: Vec<(&'static str, Option<Sql>)>| {
            pairs
                .into_iter()
                .filter_map(|(f, v)| v.map(|v| (f, v)))
                .collect::<Vec<_>>()
        };
        match operation {
            "customers.get" => {
                let items = self.rows(
                    "SELECT id, name, country, tier, created FROM customers WHERE tenant_id = ? AND id = ?",
                    vec![Sql::Text(self.tenant.clone()), s(&args, "id").ok_or_else(|| fail("invalid_argument"))?],
                    CUSTOMER,
                    ctx,
                    usage,
                )?;
                Ok(usage.output(items.into_iter().next().unwrap_or(Value::Null)))
            }
            "customers.find" => self.find(
                Find {
                    table: "customers",
                    columns: CUSTOMER,
                    filters: opt(vec![
                        ("country = ?", s(&args, "country")),
                        ("tier = ?", s(&args, "tier")),
                    ]),
                },
                &args,
                ctx,
                usage,
            ),
            "products.find" => self.find(
                Find {
                    table: "products",
                    columns: PRODUCT,
                    filters: opt(vec![("category = ?", s(&args, "category"))]),
                },
                &args,
                ctx,
                usage,
            ),
            "orders.find" | "orders.count" => {
                let filters = opt(vec![
                    ("customer_id = ?", s(&args, "customer_id")),
                    ("status = ?", s(&args, "status")),
                    ("created >= ?", s(&args, "created_from")),
                    ("created <= ?", s(&args, "created_to")),
                ]);
                if operation == "orders.find" {
                    return self.find(
                        Find {
                            table: "orders",
                            columns: ORDER,
                            filters,
                        },
                        &args,
                        ctx,
                        usage,
                    );
                }
                let mut sql = "SELECT count(*) AS count FROM orders WHERE tenant_id = ?".to_owned();
                let mut params = vec![Sql::Text(self.tenant.clone())];
                for (frag, v) in filters {
                    sql.push_str(" AND ");
                    sql.push_str(frag);
                    params.push(v);
                }
                let r = self.rows(&sql, params, &["count"], ctx, usage)?;
                Ok(usage.output(r.into_iter().next().unwrap_or(json!({"count": 0}))))
            }
            "orders.get" => {
                let id = s(&args, "id").ok_or_else(|| fail("invalid_argument"))?;
                let order = self.rows("SELECT id, customer_id, created, status FROM orders WHERE tenant_id = ? AND id = ?", vec![Sql::Text(self.tenant.clone()), id.clone()], ORDER, ctx, usage)?;
                let Some(order) = order.into_iter().next() else {
                    return Ok(usage.output(Value::Null));
                };
                let lines = self.rows(
                    "SELECT product_id, qty, unit_cents FROM order_lines WHERE tenant_id = ? AND order_id = ? ORDER BY product_id, qty",
                    vec![Sql::Text(self.tenant.clone()), id],
                    &["product_id", "qty", "unit_cents"],
                    ctx,
                    usage,
                )?;
                Ok(usage.output(json!({"order": order, "lines": lines})))
            }
            "orders.lines" => {
                let ids: Vec<Sql> = args
                    .get("order_ids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|v| Sql::Text(v.to_owned()))
                    .collect();
                if ids.is_empty() {
                    return Ok(usage.output(json!({"items": []})));
                }
                let marks = vec!["?"; ids.len()].join(", ");
                let mut params = vec![Sql::Text(self.tenant.clone())];
                params.extend(ids);
                let items = self.rows(
                    &format!("SELECT order_id, product_id, qty, unit_cents FROM order_lines WHERE tenant_id = ? AND order_id IN ({marks}) ORDER BY order_id, product_id"),
                    params,
                    &["order_id", "product_id", "qty", "unit_cents"],
                    ctx,
                    usage,
                )?;
                Ok(usage.output(json!({"items": items})))
            }
            "payments.find" => self.find(
                Find {
                    table: "payments",
                    columns: PAYMENT,
                    filters: opt(vec![
                        ("order_id = ?", s(&args, "order_id")),
                        ("method = ?", s(&args, "method")),
                        ("paid >= ?", s(&args, "paid_from")),
                        ("paid <= ?", s(&args, "paid_to")),
                    ]),
                },
                &args,
                ctx,
                usage,
            ),
            "tickets.search" => {
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| fail("invalid_argument"))?;
                let pattern = format!(
                    "%{}%",
                    text.replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                );
                self.find(
                    Find {
                        table: "tickets",
                        columns: TICKET,
                        filters: vec![(
                            "(subject LIKE ? ESCAPE '\\' OR body LIKE ?1 ESCAPE '\\')",
                            Sql::Text(pattern),
                        )],
                    },
                    &args,
                    ctx,
                    usage,
                )
            }
            _ => Err(fail("not_found")),
        }
    }
}

/// `$XDG_RUNTIME_DIR/blitz-demo` (the per-user runtime directory is private
/// to the user and survives process restarts within a login session).
fn default_root() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    base.is_absolute().then(|| base.join("blitz-demo"))
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fixture = arg(&args, "--fixture").ok_or("--fixture is required")?;
    let manifest_path = arg(&args, "--manifest").ok_or("--manifest is required")?;
    let tenant = arg(&args, "--tenant").unwrap_or_else(|| "A".into());
    // A stable private per-user root, so a restarted server finds (and the
    // runtime sweeps) the run directories a previous process left behind.
    // `Runtime::start` creates it 0700 and refuses one that is not a
    // private directory owned by this user.
    let root = match arg(&args, "--root") {
        Some(r) => PathBuf::from(r),
        None => default_root().ok_or("--root is required when XDG_RUNTIME_DIR is unset")?,
    };
    let manifest = blitz_manifest::parse(&std::fs::read(&manifest_path)?)
        .map_err(|p| format!("manifest: {p:?}"))?;
    let db = Connection::open_with_flags(
        &fixture,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let handler = Arc::new(Commerce {
        db: Mutex::new(db),
        tenant: tenant.clone(),
    });
    let mut tools = Tools::from_env().ok_or("workerd, bwrap and esbuild must be on PATH")?;
    if let Ok(exe) = std::env::current_exe()
        && let Some(sup) = exe.parent().map(|d| d.join("blitz-supervisor"))
        && sup.is_file()
    {
        tools.supervisor = sup;
    }
    let runtime =
        tokio::task::spawn_blocking(move || Runtime::start(tools, &root, Mode::Dev)).await??;
    let server = BlitzServer::new(
        manifest,
        runtime,
        handler,
        RunLimits::default(),
        // One stdio client per process: the process is the session, and its
        // grant never changes.
        Arc::new(Grant {
            session: format!("stdio-{}", std::process::id()),
            revision: "demo-1".into(),
            scopes: vec![format!("tenant:{tenant}")],
        }),
    );
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn commerce(schema: &str) -> Commerce {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(schema).unwrap();
        Commerce {
            db: Mutex::new(db),
            tenant: "A".into(),
        }
    }

    fn ctx() -> CallContext {
        CallContext {
            deadline: Instant::now() + Duration::from_secs(10),
            max_rows: 100,
            max_bytes: 1 << 20,
            scope: Scope {
                scopes: vec!["tenant:A".into()],
            },
            session: "s".into(),
            grant_revision: "1".into(),
        }
    }

    fn args(pairs: &[(&str, Canon)]) -> Canon {
        Canon::Obj(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    const ORDERS: &str = "CREATE TABLE orders(tenant_id TEXT, id TEXT PRIMARY KEY, customer_id TEXT, created DATE, status TEXT);";

    #[test]
    fn the_lookahead_row_is_charged() {
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1','c1','2024-01-01','paid'), ('A','o2','c1','2024-01-02','{}');",
            "x".repeat(500)
        ));
        let out = c
            .call("orders.find", &args(&[("limit", Canon::Int(1))]), &ctx())
            .unwrap_or_else(|_| panic!("find"));
        assert_eq!(out.value["items"].as_array().unwrap().len(), 1);
        assert_eq!(out.rows, 2);
        // The discarded second row's 500-byte status is still charged.
        let returned = serde_json::to_vec(&out.value).unwrap().len() as u64;
        assert!(
            out.bytes_read > returned + 400,
            "{} {returned}",
            out.bytes_read
        );
    }

    #[test]
    fn usage_is_retained_across_statements_and_conversion_failures() {
        // The second statement of `orders.get` fails (no `order_lines`): the
        // failure carries the first statement's row and bytes.
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1','c1','2024-01-01','paid');"
        ));
        let e = c
            .call(
                "orders.get",
                &args(&[("id", Canon::Str("o1".into()))]),
                &ctx(),
            )
            .err()
            .expect("second statement fails");
        assert_eq!(e.code, "backend_error");
        match e.settlement {
            Settlement::Done { rows, bytes } => assert!(rows == 1 && bytes > 0),
            _ => panic!("settled"),
        }
        // A cell that cannot be converted after earlier rows were read.
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1','c1','2024-01-01','paid'), ('A','o2','c1','2024-01-02', X'0102');"
        ));
        let e = c
            .call("orders.find", &args(&[]), &ctx())
            .err()
            .expect("conversion fails");
        assert_eq!(e.code, "backend_error");
        match e.settlement {
            Settlement::Done { rows, bytes } => assert!(rows == 2 && bytes > 40, "{rows} {bytes}"),
            _ => panic!("settled"),
        }
    }

    fn done(e: HandlerError) -> (String, u64, u64) {
        match e.settlement {
            Settlement::Done { rows, bytes } => (e.code, rows, bytes),
            _ => panic!("settled"),
        }
    }

    #[test]
    fn rows_are_measured_whole_before_they_are_copied() {
        // A large cell beyond the byte reservation is refused before it is
        // copied, as a deterministic overrun, with the whole row charged.
        let big = "x".repeat(10_000);
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1','c1','2024-01-01','{big}');"
        ));
        let mut small = ctx();
        small.max_bytes = 1000;
        let e = c
            .call("orders.find", &args(&[]), &small)
            .err()
            .expect("overrun");
        let (code, rows, bytes) = done(e);
        assert_eq!((code.as_str(), rows), ("result_too_large", 1));
        assert!(bytes > 10_000, "{bytes}");
        // A conversion failure in an early column still charges the later
        // columns of the same row.
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1',X'0102','2024-01-01','{big}');"
        ));
        let (code, rows, bytes) = done(
            c.call("orders.find", &args(&[]), &ctx())
                .err()
                .expect("conversion fails"),
        );
        assert_eq!((code.as_str(), rows), ("backend_error", 1));
        assert!(bytes > 10_000, "{bytes}");
    }

    #[test]
    fn the_lookahead_row_fits_the_row_reservation() {
        let c = commerce(&format!(
            "{ORDERS} INSERT INTO orders VALUES ('A','o1','c1','2024-01-01','paid'), ('A','o2','c1','2024-01-02','paid');"
        ));
        let mut one = ctx();
        one.max_rows = 1;
        // One granted row: no lookahead, a full page offers a cursor.
        let out = c
            .call("orders.find", &args(&[]), &one)
            .unwrap_or_else(|_| panic!("find"));
        assert_eq!(out.rows, 1);
        assert_eq!(out.value["items"].as_array().unwrap().len(), 1);
        assert_eq!(out.value["next_cursor"], "c1");
        let out = c
            .call(
                "orders.find",
                &args(&[("cursor", Canon::Str("c1".into()))]),
                &one,
            )
            .unwrap_or_else(|_| panic!("find"));
        assert_eq!(out.rows, 1);
        assert_eq!(out.value["next_cursor"], "c2");
        let out = c
            .call(
                "orders.find",
                &args(&[("cursor", Canon::Str("c2".into()))]),
                &one,
            )
            .unwrap_or_else(|_| panic!("find"));
        assert_eq!(out.rows, 0);
        assert_eq!(out.value["next_cursor"], Value::Null);
        // Two granted rows: one item plus the lookahead row.
        let mut two = ctx();
        two.max_rows = 2;
        let out = c
            .call("orders.find", &args(&[]), &two)
            .unwrap_or_else(|_| panic!("find"));
        assert_eq!(out.rows, 2);
        assert_eq!(out.value["items"].as_array().unwrap().len(), 1);
        assert_eq!(out.value["next_cursor"], "c1");
    }

    #[test]
    fn grant_decisions_follow_the_session_grant() {
        let c = commerce(ORDERS);
        let grant = |scopes: &[&str]| Grant {
            session: "s".into(),
            revision: "1".into(),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
        };
        let at = Instant::now();
        assert_eq!(
            c.authorize(&grant(&["tenant:A"]), "orders.find", &Canon::Null, at)
                .map(|s| s.scopes),
            Ok(vec!["tenant:A".to_owned()])
        );
        assert_eq!(
            c.authorize(&grant(&["tenant:B"]), "orders.find", &Canon::Null, at)
                .map(|s| s.scopes),
            Err(Refusal::PermissionDenied)
        );
    }
}
