//! Execute the shared structural assertions and behavioral vectors against
//! the Rust implementation, not against hard-coded expected outputs.

#![cfg(any(
    feature = "skills",
    feature = "resources",
    feature = "discovery",
    feature = "mrtr",
    feature = "tasks",
    feature = "security",
    feature = "observability",
    feature = "ui",
    feature = "experimental-2027-03-30"
))]

use blitz_mcp::protocol::{
    self, Error, Result, Sha256Digest, canonical_json, from_json, parse_json, to_json,
};
use serde_json::{Value, json};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn load(path: &str) -> Value {
    let bytes = std::fs::read(root().join(path)).unwrap();
    parse_json(&bytes, 4 * 1024 * 1024).unwrap()
}

fn valid(schema: &str, value: &Value, preview: bool) -> bool {
    #[cfg(feature = "experimental-2027-03-30")]
    if preview {
        return protocol::experimental::validate(schema, value).is_ok();
    }
    assert!(!preview);
    protocol::profile::validate(schema, value).is_ok()
}

fn suite(name: &str, execute: impl Fn(&str, &Value) -> Result<Value>) {
    let relative = format!("{name}/vectors.json");
    let vectors = load(&relative);
    let index = load("digests.json");
    let digest = Sha256Digest::of(&canonical_json(&vectors).unwrap());
    assert_eq!(
        index["files"][relative],
        digest.as_str(),
        "fixture digest mismatch"
    );
    assert_eq!(vectors["suite"], name);
    assert_eq!(vectors["version"], 1);
    let preview = vectors["experimental"].as_bool().unwrap();
    assert_eq!(
        vectors["protocolVersion"],
        if preview {
            "2027-03-30"
        } else {
            protocol::VERSION
        }
    );
    let cases = vectors["vectors"].as_array().unwrap();
    assert_ne!(cases.len(), 0);
    let mut seen = std::collections::BTreeSet::new();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        assert!(seen.insert(id), "duplicate {name}/{id}");
        let operation = case["operation"].as_str().unwrap();
        let actual = if operation == "schema" {
            json!(valid(
                case["schema"].as_str().unwrap(),
                &case["input"],
                preview
            ))
        } else {
            execute(operation, &case["input"])
                .unwrap_or_else(|error| json!({"ok":false,"reason":error.reason()}))
        };
        assert_eq!(&actual, &case["expected"], "{name}/{id}");
        for check in case["checks"].as_array().into_iter().flatten() {
            let value = case.pointer(check["target"].as_str().unwrap()).unwrap();
            assert_eq!(
                valid(check["schema"].as_str().unwrap(), value, preview),
                check["valid"].as_bool().unwrap(),
                "{name}/{id} independent check"
            );
        }
    }
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap()
}
fn number(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap()
}
fn count(v: &Value, key: &str) -> usize {
    usize::try_from(number(v, key)).unwrap()
}
fn boolean(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap()
}
fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().unwrap()
}
fn decode<T: serde::de::DeserializeOwned>(v: &Value, key: &str) -> Result<T> {
    from_json(v[key].clone())
}

#[cfg(feature = "skills")]
#[test]
fn skills() {
    use blitz_mcp::{
        protocol::{SkillUri, decode_contents},
        skills::*,
    };
    suite("skills", |operation, v| match operation {
        "skills.frontmatter" => Ok(
            json!({"ok":true,"frontmatter":parse_frontmatter(string(v,"text").as_bytes(), string(v,"directory"))?}),
        ),
        "skills.manifest" => {
            let files = v["files"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(path, value)| {
                    Ok((
                        path.clone(),
                        decode_contents(value, MAX_SKILL_BYTES)
                            .map_err(|_| Error::new("invalid_skill"))?,
                    ))
                })
                .collect::<Result<_>>()?;
            let provider = EmbeddedProvider::new(string(v, "skillPath"), files)?;
            Ok(json!({"ok":true,"skill":provider.skill()}))
        }
        "skills.verify" => {
            verify_file(
                &decode::<Skill>(v, "skill").map_err(|_| Error::new("invalid_manifest"))?,
                string(v, "uri"),
                &v["contents"],
            )?;
            Ok(json!({"ok":true}))
        }
        "skills.approval" => Ok(json!(approval_matches(
            string(v, "approvedOrigin"),
            &decode(v, "approved")?,
            string(v, "currentOrigin"),
            &decode(v, "current")?
        ))),
        "skills.catalog" => {
            let entries = array(v, "entries")
                .iter()
                .map(|entry| {
                    let access = if entry.get("principals").is_some() {
                        Access::Principals(decode(entry, "principals")?)
                    } else {
                        Access::Public
                    };
                    Ok(CatalogEntry {
                        skill: decode(entry, "skill")?,
                        access,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let view = CatalogView::new(
                &entries,
                string(v, "principal"),
                boolean(v, "tenantFiltered"),
                number(v, "ttlMs"),
            )?;
            if v["method"] == "skills/list" {
                to_json(&view.list())
            } else {
                to_json(&view.get(&SkillUri::new(string(v, "uri"))?)?)
            }
        }
        "skills.directory" => to_json(&directory_children(
            boolean(v, "directoryRead"),
            string(v, "mimeType"),
            string(v, "uri"),
            &decode::<Vec<_>>(v, "resources")?,
            number(v, "ttlMs"),
            decode(v, "cacheScope")?,
        )?),
        _ => panic!("unhandled skills operation {operation}"),
    });
}

#[cfg(feature = "resources")]
#[test]
fn resources() {
    use blitz_mcp::{
        protocol::{ResourceUri, SubscriptionId},
        resources::*,
    };
    use rmcp::model::CallToolResult;
    suite("resources", |operation, v| match operation {
        "resources.resolve" => {
            let mut router = ResourceRouter::new(ResourceGuard::new(
                ResourceUri::new("mem://samples")?,
                4096,
            )?);
            let hint = CacheHint::new(1000, CacheScope::Public);
            for entry in array(v, "static") {
                let uri = string(entry, "uri");
                let mut contents = entry["contents"].clone();
                contents["uri"] = json!(uri);
                router.add_static(Resource::new(uri, "Sample"), from_json(contents)?, hint)?;
            }
            for template in array(v, "templates") {
                let pattern = string(template, "uriTemplate");
                let bindings = decode(template, "variables")?;
                let uri = expand_template(pattern, &bindings)?;
                let mut contents = template["contents"].clone();
                contents["uri"] = json!(uri);
                router.add_bound_template(
                    ResourceTemplate::new(pattern, "Sample"),
                    bindings,
                    from_json(contents)?,
                    hint,
                )?;
            }
            let result = router.resolve(&ResourceUri::new(string(v, "uri"))?, "tenant-a")?;
            let mut contents = to_json(&result.contents)?;
            contents.as_object_mut().unwrap().remove("uri");
            Ok(json!({"ok":true,"route":result.route,"contents":contents}))
        }
        "resources.guard" => {
            ResourceGuard::new(ResourceUri::new(string(v, "root"))?, count(v, "maxBytes"))?
                .check(&ResourceUri::new(string(v, "uri"))?, &v["contents"])?;
            Ok(json!({"ok":true}))
        }
        "resources.overflow" => {
            let result: CallToolResult = decode(v, "result")?;
            let policy = OverflowPolicy::new(
                count(v, "thresholdBytes"),
                CacheHint::new(number(v, "ttlMs"), decode(v, "cacheScope")?),
            );
            if let Some(payload) = policy.plan(&result)? {
                let uri = ResourceUri::new(string(v, "uri"))?;
                Ok(json!({"result":payload.link(&uri),"stored":payload.resource(&uri)}))
            } else {
                Ok(json!({"result":result,"stored":null}))
            }
        }
        "resources.cache" => Ok(json!(
            CacheHint::new(number(v, "ttlMs"), decode(v, "cacheScope")?).is_fresh(
                number(v, "receivedAtMs"),
                number(v, "nowMs"),
                string(v, "cachedFor"),
                string(v, "principal")
            )
        )),
        "resources.subscription" => {
            let plan = SubscriptionPlan::new(
                SubscriptionId::new(decode(v, "id")?)?,
                &decode(v, "requested")?,
                &decode(v, "supported")?,
            );
            let mut frames = vec![plan.acknowledgement()];
            for event in array(v, "events") {
                if let Some(frame) = plan.notification(&from_json(event.clone())?)? {
                    frames.push(frame);
                }
            }
            to_json(&frames)
        }
        _ => panic!("unhandled resources operation {operation}"),
    });
}

#[cfg(feature = "discovery")]
#[test]
fn discovery() {
    use axum::http::{HeaderMap, HeaderName, HeaderValue};
    use blitz_mcp::discovery::{RoutingHeaders, ToolCatalog};
    suite("discovery", |operation, v| match operation {
        "discovery.tools" => {
            let catalog = ToolCatalog::from_wire(array(v, "tools"), count(v, "schemaBudgetBytes"))?;
            Ok(json!({"ok":true,"tools":catalog.tools(),"schemaBytes":catalog.schema_bytes()}))
        }
        "discovery.headers" => {
            let headers = RoutingHeaders::for_request(&v["request"])?;
            if let Some(received) = v["received"].as_object() {
                let mut values = HeaderMap::new();
                for (name, value) in received {
                    values.append(
                        HeaderName::from_bytes(name.as_bytes()).unwrap(),
                        HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
                    );
                }
                headers.verify(&values)?;
            }
            Ok(json!({"ok":true,"headers":headers.as_json()}))
        }
        _ => panic!("unhandled discovery operation {operation}"),
    });
}

#[cfg(feature = "mrtr")]
#[test]
fn mrtr() {
    use blitz_mcp::mrtr::{RequestBinding, verify_claims};
    suite("mrtr", |operation, v| {
        assert_eq!(operation, "mrtr.continuation");
        let binding = RequestBinding {
            principal: string(v, "principal"),
            method: string(v, "method"),
            name: string(v, "name"),
        };
        verify_claims(
            &decode(v, "claims")?,
            boolean(v, "authenticated"),
            binding,
            number(v, "nowMs"),
        )?;
        Ok(json!({"ok":true}))
    });
}

#[cfg(feature = "tasks")]
#[test]
fn tasks() {
    use blitz_mcp::tasks::{Lifecycle, LifecycleEvent, create_task_result};
    use std::collections::BTreeSet;
    suite("tasks", |operation, v| match operation {
        "tasks.create" => {
            protocol::profile::check("core", "CallToolRequest", &v["request"])?;
            let capabilities = from_json(
                v["request"]["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"]
                    .clone(),
            )?;
            to_json(&create_task_result(
                &capabilities,
                &decode(v, "task")?,
                boolean(v, "durable"),
            )?)
        }
        "tasks.transition" => {
            let mut lifecycle = Lifecycle {
                status: decode(v, "status")?,
                cancel_requested: v["cancelRequested"].as_bool().unwrap_or(false),
            };
            let mut results = Vec::new();
            for action in array(v, "actions") {
                let event = match string(action, "event") {
                    "tasks/get" => LifecycleEvent::Get,
                    "tasks/cancel" => LifecycleEvent::Cancel,
                    "cancel_ack" => LifecycleEvent::CancelAck,
                    "request_input" => LifecycleEvent::RequestInput,
                    "complete" => LifecycleEvent::Complete,
                    "fail" => LifecycleEvent::Fail,
                    "tasks/update" => {
                        let expected: BTreeSet<String> = decode(action, "pending")?;
                        let provided = action["inputResponses"]
                            .as_object()
                            .unwrap()
                            .keys()
                            .cloned()
                            .collect::<BTreeSet<_>>();
                        LifecycleEvent::Update {
                            inputs_match: expected == provided,
                        }
                    }
                    other => panic!("unknown lifecycle event {other}"),
                };
                let accepted = lifecycle.apply(event);
                results.push(json!({"accepted":accepted,"status":lifecycle.status,"cancelRequested":lifecycle.cancel_requested}));
            }
            to_json(&results)
        }
        _ => panic!("unhandled tasks operation {operation}"),
    });
}

#[cfg(feature = "observability")]
#[test]
fn observability() {
    use blitz_mcp::observability::{TelemetryAttributes, TraceContext};
    suite("observability", |operation, v| match operation {
        "observability.trace" => {
            let trace =
                TraceContext::extract(&v["_meta"])?.ok_or(Error::new("invalid_trace_context"))?;
            Ok(json!({"ok":true,"_meta":trace.as_json()?}))
        }
        "observability.redact" => to_json(&TelemetryAttributes::project(v)?),
        _ => panic!("unhandled observability operation {operation}"),
    });
}

#[cfg(feature = "ui")]
#[test]
fn ui() {
    suite("ui", |operation, v| {
        assert_eq!(operation, "ui.bundle");
        blitz_mcp::ui::validate_bundle(&v["bundle"], count(v, "summaryBudgetBytes"))?;
        Ok(json!({"ok":true}))
    });
}

#[cfg(feature = "security")]
#[test]
fn security() {
    use blitz_mcp::security::{
        AccessGrant, AuthorizationPolicy, CimdFetch, CimdOptions, LockfileVerification, authorize,
        check_cimd, validate_issuer, verify_lockfile,
    };
    suite("security", |operation, v| match operation {
        "security.authorize" => {
            let policy = AuthorizationPolicy::new(
                string(v, "resource"),
                string(v, "resourceMetadata"),
                decode::<Vec<String>>(v, "requiredScopes")?,
            )?;
            let grant = AccessGrant {
                verified: boolean(v, "verified"),
                audiences: decode(v, "audiences")?,
                scopes: decode(v, "scopes")?,
                ..AccessGrant::default()
            };
            let decision = authorize(&policy, &grant);
            // The fixture contract carries only the step-up challenge; the
            // library also emits the RFC 9728 challenge on 401.
            let mut projected = json!({"status": decision.status});
            if let Some(error) = decision.error {
                projected["error"] = json!(error);
            }
            if decision.status == 403 {
                projected["wwwAuthenticate"] = json!(decision.www_authenticate);
            }
            Ok(projected)
        }
        "security.issuer" => Ok(json!(validate_issuer(
            string(v, "expectedIssuer"),
            v["iss"].as_str()
        ))),
        "security.cimd" => {
            check_cimd(
                &CimdFetch {
                    draft: string(v, "draft"),
                    document: &v["document"],
                    requested_id: string(v, "requestedId"),
                    fetched_id: string(v, "fetchedId"),
                    status: u16::try_from(number(v, "status")).unwrap(),
                    redirected: boolean(v, "redirected"),
                },
                &CimdOptions::default(),
            )?;
            Ok(json!({"ok":true}))
        }
        "security.lockfile" => Ok(match verify_lockfile(&v["lockfile"], &v["snapshots"])? {
            LockfileVerification::Verified => json!({"ok":true}),
            LockfileVerification::Mismatch(changed) => {
                json!({"ok":false,"reason":"digest_mismatch","changed":changed})
            }
        }),
        other => panic!("unhandled security operation {other}"),
    });
}

#[cfg(feature = "experimental-2027-03-30")]
#[test]
fn experimental() {
    use blitz_mcp::experimental::{
        CimdFetch, EventDeduplicator, Negotiation, check_revision, interceptor_order, plan_uploads,
        select_variant,
    };
    use std::collections::BTreeMap;
    suite("experimental-2027-03-30", |operation, v| {
        match operation.strip_prefix("experimental-2027-03-30.").unwrap() {
            "gate" => to_json(&Negotiation::select(
                boolean(v, "enabled"),
                &decode::<Vec<_>>(v, "requested")?,
                &decode::<Vec<_>>(v, "peerExtensions")?,
            )),
            "cimd" => {
                CimdFetch {
                    draft: string(v, "draft"),
                    document: &v["document"],
                    requested_id: string(v, "requestedId"),
                    fetched_id: string(v, "fetchedId"),
                    status: u16::try_from(number(v, "status")).unwrap(),
                    redirected: boolean(v, "redirected"),
                }
                .validate()?;
                Ok(json!({"ok":true}))
            }
            "files" => Ok(
                json!({"ok":true,"uploadIds":plan_uploads(array(v,"files"),number(v,"maxSize"),boolean(v,"uploadSupported"))?}),
            ),
            "interceptors" => to_json(&interceptor_order(
                array(v, "interceptors"),
                string(v, "event"),
                string(v, "phase"),
            )?),
            "events" => {
                let mut dedup = EventDeduplicator::new(decode::<Vec<String>>(v, "seen")?, 1024)?;
                let events =
                    dedup.accept(string(v, "name"), &v["payloadSchema"], array(v, "events"))?;
                Ok(json!({"events":events,"seen":dedup.seen()}))
            }
            "variants" => {
                let available: Vec<String> = decode(v, "availableVariants")?;
                let catalogs: BTreeMap<String, Value> = decode(v, "catalogs")?;
                let (selected, tools) =
                    select_variant(&available, v["selected"].as_str(), &catalogs)?;
                Ok(json!({"ok":true,"variant":selected,"tools":tools}))
            }
            "filesystems" => {
                check_revision(
                    string(v, "method"),
                    v["currentRevision"].as_str(),
                    v["ifMatch"].as_str(),
                    v["ifNoneMatch"].as_str(),
                )?;
                Ok(json!({"ok":true}))
            }
            other => panic!("unhandled preview operation {other}"),
        }
    });
}
