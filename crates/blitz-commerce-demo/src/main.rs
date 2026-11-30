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
//! returns). This is a demo adapter, not a gated ReadScope adapter.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use blitz_core::ingress::{Canon, to_json};
use blitz_sandbox::broker::{
    CallContext, Handler, HandlerError, Output, Refusal, Scope, Settlement,
};
use blitz_sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_server::{BlitzServer, Grant};
use rmcp::ServiceExt;
use rusqlite::{Connection, OpenFlags, params_from_iter, types::Value as Sql};
use serde_json::{Map, Value, json};

const DEFAULT_LIMIT: i64 = 100;

struct Commerce {
    db: Mutex<Connection>,
    tenant: String,
}

fn fail(code: &str) -> HandlerError {
    HandlerError {
        code: code.into(),
        settlement: Settlement::Done { rows: 0, bytes: 0 },
    }
}

/// Bytes of backend data a failed query consumed (its rows read so far).
fn consumed(rows: &[Value]) -> u64 {
    serde_json::to_vec(rows).map_or(u64::MAX, |b| b.len() as u64)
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
    fn rows(
        &self,
        sql: &str,
        params: Vec<Sql>,
        columns: &[&str],
        ctx: &CallContext,
    ) -> Result<Vec<Value>, HandlerError> {
        let mut db = self.db.lock().map_err(|_| fail("backend_error"))?;
        let deadline = ctx.deadline;
        // Interrupt the query at the call deadline (end-to-end, in-process).
        db.progress_handler(1000, Some(move || Instant::now() >= deadline))
            .map_err(|_| fail("backend_error"))?;
        let result = Self::query(&db, sql, params, columns, ctx.max_rows);
        let _ = db.progress_handler(0, None::<fn() -> bool>);
        result
    }

    fn query(
        db: &Connection,
        sql: &str,
        params: Vec<Sql>,
        columns: &[&str],
        max_rows: u64,
    ) -> Result<Vec<Value>, HandlerError> {
        let mut stmt = db.prepare(sql).map_err(|_| fail("backend_error"))?;
        let mut out = Vec::new();
        let mut rows = stmt
            .query(params_from_iter(params))
            .map_err(|_| fail("deadline_exceeded"))?;
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    let mut obj = Map::new();
                    for (i, c) in columns.iter().enumerate() {
                        let v: Sql = row.get(i).map_err(|_| fail("backend_error"))?;
                        obj.insert(
                            (*c).to_owned(),
                            match v {
                                Sql::Null => Value::Null,
                                Sql::Integer(n) => json!(n),
                                Sql::Text(t) => json!(t),
                                _ => return Err(fail("backend_error")),
                            },
                        );
                    }
                    out.push(Value::Object(obj));
                    if out.len() as u64 > max_rows {
                        return Err(HandlerError {
                            code: "capacity".into(),
                            settlement: Settlement::Done {
                                rows: out.len() as u64,
                                bytes: consumed(&out),
                            },
                        });
                    }
                }
                Ok(None) => return Ok(out),
                // Interrupted by the deadline: the query has stopped.
                Err(_) => {
                    return Err(HandlerError {
                        code: "deadline_exceeded".into(),
                        settlement: Settlement::Done {
                            rows: out.len() as u64,
                            bytes: consumed(&out),
                        },
                    });
                }
            }
        }
    }

    fn find(
        &self,
        f: Find<'_>,
        args: &Map<String, Value>,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        let limit = args
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, 500)
            .min(ctx.max_rows.saturating_sub(1).max(1) as i64);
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
        params.push(Sql::Integer(limit + 1));
        params.push(Sql::Integer(offset));
        let mut items = self.rows(&sql, params, f.columns, ctx)?;
        let rows = items.len() as u64;
        let next = if items.len() as i64 > limit {
            items.truncate(limit as usize);
            Some(format!("c{}", offset + limit))
        } else {
            None
        };
        Ok(Output {
            value: json!({"items": items, "next_cursor": next}),
            rows,
        })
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
    /// scope; anything else is not covered by the grant.
    fn authorize(&self, operation: &str, _: &Canon) -> Result<Scope, Refusal> {
        if !OPERATIONS.contains(&operation) {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![self.tenant_scope()],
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
                )?;
                let rows = items.len() as u64;
                Ok(Output {
                    value: items.into_iter().next().unwrap_or(Value::Null),
                    rows,
                })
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
            ),
            "products.find" => self.find(
                Find {
                    table: "products",
                    columns: PRODUCT,
                    filters: opt(vec![("category = ?", s(&args, "category"))]),
                },
                &args,
                ctx,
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
                    );
                }
                let mut sql = "SELECT count(*) AS count FROM orders WHERE tenant_id = ?".to_owned();
                let mut params = vec![Sql::Text(self.tenant.clone())];
                for (frag, v) in filters {
                    sql.push_str(" AND ");
                    sql.push_str(frag);
                    params.push(v);
                }
                let r = self.rows(&sql, params, &["count"], ctx)?;
                Ok(Output {
                    value: r.into_iter().next().unwrap_or(json!({"count": 0})),
                    rows: 1,
                })
            }
            "orders.get" => {
                let id = s(&args, "id").ok_or_else(|| fail("invalid_argument"))?;
                let order = self.rows("SELECT id, customer_id, created, status FROM orders WHERE tenant_id = ? AND id = ?", vec![Sql::Text(self.tenant.clone()), id.clone()], ORDER, ctx)?;
                let Some(order) = order.into_iter().next() else {
                    return Ok(Output {
                        value: Value::Null,
                        rows: 0,
                    });
                };
                let lines = self.rows(
                    "SELECT product_id, qty, unit_cents FROM order_lines WHERE tenant_id = ? AND order_id = ? ORDER BY product_id, qty",
                    vec![Sql::Text(self.tenant.clone()), id],
                    &["product_id", "qty", "unit_cents"],
                    ctx,
                )?;
                let rows = 1 + lines.len() as u64;
                Ok(Output {
                    value: json!({"order": order, "lines": lines}),
                    rows,
                })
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
                    return Ok(Output {
                        value: json!({"items": []}),
                        rows: 0,
                    });
                }
                let marks = vec!["?"; ids.len()].join(", ");
                let mut params = vec![Sql::Text(self.tenant.clone())];
                params.extend(ids);
                let items = self.rows(
                    &format!("SELECT order_id, product_id, qty, unit_cents FROM order_lines WHERE tenant_id = ? AND order_id IN ({marks}) ORDER BY order_id, product_id"),
                    params,
                    &["order_id", "product_id", "qty", "unit_cents"],
                    ctx,
                )?;
                let rows = items.len() as u64;
                Ok(Output {
                    value: json!({"items": items}),
                    rows,
                })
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
                )
            }
            _ => Err(fail("not_found")),
        }
    }
}

struct RootGuard(PathBuf);

impl Drop for RootGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
    let explicit_root = arg(&args, "--root").map(PathBuf::from);
    let default_root = explicit_root.is_none().then(|| {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| "/tmp".into());
        base.join(format!("blitz-demo-{}", std::process::id()))
    });
    let root = explicit_root.or(default_root.clone()).expect("one root");
    // A default root is ours: remove it when the server exits normally.
    let _cleanup = default_root.map(RootGuard);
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
        Grant {
            revision: "demo-1".into(),
            scopes: vec![format!("tenant:{tenant}")],
        },
    );
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
