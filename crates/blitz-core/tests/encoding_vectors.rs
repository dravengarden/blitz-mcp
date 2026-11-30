//! The Rust ingress must agree with the reference on every encoding vector.

use std::collections::BTreeMap;

use blitz_core::ingress::{Grammar, digest, ingest};
use serde_json::Value;

fn b64(s: &str) -> Vec<u8> {
    let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for c in s.bytes().filter(|c| *c != b'=') {
        bits = (bits << 6) | table.iter().position(|t| *t == c).unwrap() as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    out
}

#[test]
fn all_encoding_vectors_match_the_reference() {
    let doc: Value =
        serde_json::from_str(include_str!("../../../spec/vectors/encoding/v1.json")).unwrap();
    let numeric: BTreeMap<String, Grammar> = doc["numeric"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), Grammar::parse(v.as_str().unwrap()).unwrap()))
        .collect();
    let vectors = doc["vectors"].as_array().unwrap();
    assert!(vectors.len() >= 28);
    for v in vectors {
        let raw = match v.get("raw_base64") {
            Some(b) => b64(b.as_str().unwrap()),
            None => v["raw"].as_str().unwrap().as_bytes().to_vec(),
        };
        let got = match ingest(&raw, &numeric) {
            Ok(args) => (
                "accept".to_owned(),
                digest(v["operation"].as_str().unwrap(), &args),
            ),
            Err(r) => ("reject".to_owned(), r.code.to_owned()),
        };
        let want_detail = v
            .get("digest")
            .or_else(|| v.get("reason"))
            .and_then(Value::as_str)
            .unwrap();
        assert_eq!(
            got,
            (
                v["expect"].as_str().unwrap().to_owned(),
                want_detail.to_owned()
            ),
            "vector {}",
            v["id"]
        );
    }
}
