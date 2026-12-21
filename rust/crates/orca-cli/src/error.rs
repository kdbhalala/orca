//! CLI error envelopes and exit codes matching `src/cli/output/cli-error.ts` and `cli-exit-code.ts`.

use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct CliError {
    pub code: String,
    pub message: String,
    // Boxed so GPUI's serde_json/preserve_order feature does not push CliError past result_large_err.
    pub data: Option<Box<Value>>,
    pub runtime_id: Option<String>,
    pub exit_code: u8,
}

impl CliError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
            runtime_id: None,
            exit_code: 1,
        }
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(Box::new(data));
        self
    }

    pub fn with_runtime_id(mut self, runtime_id: Option<String>) -> Self {
        self.runtime_id = runtime_id;
        self
    }

    pub fn unsupported(command_path: &str) -> Self {
        Self::new(
            "method_not_supported",
            format!("Not supported in this build: {command_path}"),
        )
    }

    pub fn unknown_command(command_path: &str) -> Self {
        Self::new(
            "invalid_argument",
            format!("Unknown command: {command_path}"),
        )
    }

    /// Formats and prints the error matching `reportCliError` in `src/cli/output/cli-error.ts`.
    pub fn report(&self, json_mode: bool) {
        if json_mode {
            let mut err_obj = serde_json::Map::new();
            err_obj.insert("code".to_owned(), Value::String(self.code.clone()));
            err_obj.insert("message".to_owned(), Value::String(self.message.clone()));
            if let Some(ref data) = self.data {
                err_obj.insert("data".to_owned(), data.as_ref().clone());
            }
            let envelope = json!({
                "id": "local",
                "ok": false,
                "error": Value::Object(err_obj),
                "_meta": {
                    "runtimeId": self.runtime_id
                }
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| envelope.to_string())
            );
            return;
        }
        eprintln!("{}", self.message);
        if let Some(data) = &self.data
            && let Value::Object(map) = data.as_ref()
            && let Some(Value::Array(steps)) = map.get("nextSteps")
        {
            for step in steps {
                if let Some(s) = step.as_str() {
                    eprintln!("Next step: {s}");
                }
            }
        }
    }
}
