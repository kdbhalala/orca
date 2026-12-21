mod diff;
mod golden;
mod normalize;
mod replay;
mod requests;

use normalize::Level;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "rpc-golden <command>

  check  <goldens-dir>                 decode and hash-verify every golden, print the request census
  census <goldens-dir> [--json]        methods ranked by the number of goldens that send them
  diff   <before-dir> <after-dir>      rpc:diff for two golden directories (exit 0 even when they differ)
  replay <goldens-dir> (--metadata <orca-runtime.json> | --socket <path> --token <token>)
         [--level shape|full] [--only <method-prefix>] [--timeout-secs N]
         replays every golden request against a runtime socket and diffs each reply with the scripted one";

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn run(args: Vec<String>) -> Result<ExitCode, String> {
    let cmd = args.first().map(String::as_str).unwrap_or_default();
    let dir = |i: usize| {
        args.get(i)
            .map(PathBuf::from)
            .ok_or_else(|| USAGE.to_owned())
    };
    match cmd {
        "check" | "census" => {
            let (goldens, errs) = golden::load_dir_report(&dir(1)?)?;
            let rows = requests::census(&goldens);
            if args.iter().any(|a| a == "--json") {
                let v: Vec<_> = rows
                    .iter()
                    .map(|(m, g, r)| serde_json::json!({"method": m, "goldens": g, "requests": r}))
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
                );
            } else {
                let total: usize = rows.iter().map(|r| r.2).sum();
                println!(
                    "{} goldens decoded and hash-verified; {} distinct methods, {total} requests",
                    goldens.len(),
                    rows.len()
                );
                if cmd == "census" {
                    rows.iter()
                        .for_each(|(m, g, r)| println!("{g:4} goldens {r:5} requests  {m}"));
                }
            }
            for e in &errs {
                eprintln!("ERROR: {e}");
            }
            Ok(if errs.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        "diff" => {
            let (before, after) = (golden::load_dir(&dir(1)?)?, golden::load_dir(&dir(2)?)?);
            print!("{}", diff::diff_sets(&before, &after).0);
            Ok(ExitCode::SUCCESS)
        }
        "replay" => {
            let goldens = golden::load_dir(&dir(1)?)?;
            let ep = match flag(&args, "--metadata") {
                Some(m) => replay::endpoint_from_metadata(std::path::Path::new(&m))?,
                None => replay::Endpoint {
                    path: flag(&args, "--socket").ok_or(USAGE)?,
                    token: flag(&args, "--token").ok_or(USAGE)?,
                },
            };
            let level = match flag(&args, "--level").as_deref() {
                Some("full") => Level::Full,
                None | Some("shape") => Level::Shape,
                Some(other) => return Err(format!("unknown --level {other}")),
            };
            let only = flag(&args, "--only");
            let timeout = Duration::from_secs(
                flag(&args, "--timeout-secs")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(15),
            );
            let (mut ok, mut bad, mut unjudged) = (0, 0, 0);
            for g in &goldens {
                for r in requests::requests_of(g)
                    .iter()
                    .filter(|r| only.as_ref().is_none_or(|p| r.method.starts_with(p)))
                {
                    match replay::replay_one(&ep, r, level, timeout) {
                        replay::Outcome::Match => ok += 1,
                        replay::Outcome::Unjudged(_) => unjudged += 1,
                        replay::Outcome::Mismatch(why) | replay::Outcome::Error(why) => {
                            bad += 1;
                            println!("DIFF {} {}: {why}", r.golden, r.name);
                        }
                    }
                }
            }
            println!("{ok} match, {bad} differ, {unjudged} not judgeable (no scripted reply)");
            Ok(if bad == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    run(std::env::args().skip(1).collect()).unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::from(2)
    })
}
