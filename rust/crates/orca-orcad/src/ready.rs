//! Serve readiness output, byte-compatible with `serve-readiness.ts` for the fields Rust fills.
use serde_json::{Value, json};

pub enum Pairing {
    Offer {
        url: String,
        endpoint: String,
        device_id: String,
    },
    Disabled,
    Unavailable,
}

pub struct Readiness {
    pub runtime_id: String,
    pub bound: Option<String>,
    pub advertised: Option<String>,
    pub pairing: Pairing,
}

fn pairing(p: &Pairing) -> Value {
    match p {
        Pairing::Offer {
            url,
            endpoint,
            device_id,
        } => json!({"available": true, "url": url, "endpoint": endpoint, "deviceId": device_id,
            "webClientUrl": null, "scope": "mobile", "qr": null}),
        Pairing::Disabled => json!({"available": false, "reason": "disabled_by_operator",
            "guidance": "Restart without --no-pairing to create a client pairing offer."}),
        Pairing::Unavailable => json!({"available": false, "reason": "e2ee_key_unavailable",
            "guidance": "Pairing offers need a bound WebSocket endpoint."}),
    }
}

pub fn render(r: &Readiness, json_mode: bool) -> String {
    let pairing = pairing(&r.pairing);
    if json_mode {
        return json!({
            "type": "orca_server_ready", "schemaVersion": 1, "runtimeId": r.runtime_id,
            "endpoint": r.bound, "boundEndpoint": r.bound, "advertisedEndpoint": r.advertised,
            "managedWslCliReconciliation": "settled", "pairing": pairing,
        })
        .to_string();
    }
    [
        "Orca server ready".to_owned(),
        format!(
            "Bound endpoint: {}",
            r.bound.as_deref().unwrap_or("websocket unavailable")
        ),
        format!(
            "Advertised endpoint: {}",
            r.advertised.as_deref().unwrap_or("unavailable")
        ),
    ]
    .into_iter()
    .chain(match &r.pairing {
        Pairing::Offer { url, .. } => vec![format!("Pairing URL: {url}")],
        _ => vec![
            format!(
                "Pairing unavailable: {}",
                pairing["reason"].as_str().unwrap_or_default()
            ),
            format!(
                "Pairing guidance: {}",
                pairing["guidance"].as_str().unwrap_or_default()
            ),
        ],
    })
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_and_json_shapes() {
        let r = Readiness {
            runtime_id: "rt".into(),
            bound: Some("ws://127.0.0.1:1".into()),
            advertised: None,
            pairing: Pairing::Disabled,
        };
        let human = render(&r, false);
        assert!(human.starts_with("Orca server ready\nBound endpoint: ws://127.0.0.1:1\nAdvertised endpoint: unavailable\nPairing unavailable: disabled_by_operator"));
        let v: Value = serde_json::from_str(&render(&r, true)).expect("json");
        assert_eq!(v["type"], "orca_server_ready");
        assert_eq!(v["pairing"]["reason"], "disabled_by_operator");
    }
}
