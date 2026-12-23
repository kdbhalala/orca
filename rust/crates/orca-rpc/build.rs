use std::{env, fs, path::PathBuf};
fn main() {
    let path = "../../spec/rpc/methods.json";
    println!("cargo:rerun-if-changed={path}");
    let spec: serde_json::Value =
        serde_json::from_slice(&fs::read(path).expect("RPC catalog")).expect("valid catalog");
    let mut rows = Vec::new();
    for m in spec["methods"].as_array().expect("methods") {
        rows.push(format!(
            "({}, {}, {}, {}, {}, {}),",
            m["name"],
            m["permission"],
            m["callers"]["mobile"],
            m["callers"]["bot-share"],
            m["kind"] == "stream",
            m["share"]
        ));
    }
    // Rust-only methods: no mobile and no bot-share caller.
    for name in [
        "start",
        "send",
        "interrupt",
        "answer",
        "setModel",
        "setPermissionMode",
        "close",
        "list",
        "chats",
        "history",
        "state",
        "subscribe",
        "unsubscribe",
    ] {
        rows.push(format!(
            "(\"claudeChat.{name}\", \"workspace\", false, false, {}, \"not-shared\"),",
            name == "subscribe"
        ));
    }
    rows.sort_by_key(|s| s.split('"').nth(1).unwrap_or_default().to_owned());
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("out dir")).join("rules.rs"),
        format!("&[{}]", rows.join("\n")),
    )
    .expect("write rules");
}
