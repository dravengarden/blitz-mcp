//! blitz-gen: validate a manifest and write `api.d.ts` and `help.json`.
//!
//! Usage: blitz-gen MANIFEST.json [--out DIR] [--check]
//! `--check` compares with existing files in DIR instead of writing them.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(input) = args.first() else {
        eprintln!("usage: blitz-gen MANIFEST.json [--out DIR] [--check]");
        return ExitCode::from(2);
    };
    let out = args
        .iter()
        .position(|a| a == "--out")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let check = args.iter().any(|a| a == "--check");
    let bytes = match std::fs::read(input) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{input}: {e}");
            return ExitCode::from(2);
        }
    };
    let manifest = match blitz_manifest::parse(&bytes) {
        Ok(m) => m,
        Err(problems) => {
            for p in problems {
                eprintln!("{input}: {p}");
            }
            return ExitCode::FAILURE;
        }
    };
    println!("{}", manifest.revision);
    let Some(dir) = out else {
        return ExitCode::SUCCESS;
    };
    let files = [
        ("api.d.ts", blitz_manifest::declarations(&manifest)),
        (
            "help.json",
            format!("{:#}\n", blitz_manifest::help(&manifest)),
        ),
    ];
    let mut stale = false;
    for (name, content) in files {
        let path = dir.join(name);
        if check {
            if std::fs::read_to_string(&path).ok().as_deref() != Some(content.as_str()) {
                eprintln!("{}: out of date", path.display());
                stale = true;
            }
        } else if let Err(e) =
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, content))
        {
            eprintln!("{}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    if stale {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
