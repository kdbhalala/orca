use crate::error::{invalid_argument, runtime_error};
use orca_core::models::settings::SettingsSnapshot;
use orca_rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

pub const KEY: &str = "terminalQuickCommands";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    mutation: Mutation,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Mutation {
    Delete { id: String },
    Upsert { command: Command },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Command {
    id: String,
    label: String,
    action: Option<String>,
    command: Option<String>,
    append_enter: Option<bool>,
    agent: Option<String>,
    prompt: Option<String>,
    scope: Option<Scope>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Scope {
    Global,
    Repo {
        #[serde(rename = "repoId")]
        repo_id: String,
    },
}

fn bounded(value: &str, max: usize) -> Result<(), RpcError> {
    if value.encode_utf16().count() > max {
        return Err(invalid_argument("Quick command field exceeds limit"));
    }
    Ok(())
}

fn readable(item: &Value) -> bool {
    item["action"] != "agent-prompt"
        || item["prompt"]
            .as_str()
            .is_some_and(|p| p.encode_utf16().count() <= 6000)
}

pub fn project_legacy(list: &mut Vec<Value>) {
    list.retain(readable);
    list.truncate(40);
}

impl Update {
    pub fn apply(&self, settings: &mut SettingsSnapshot, legacy: bool) -> Result<(), RpcError> {
        let commands = settings
            .extra
            .entry(KEY.into())
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| runtime_error("Invalid terminalQuickCommands"))?;
        match &self.mutation {
            Mutation::Delete { id } => {
                bounded(id, 80)?;
                if id.is_empty() {
                    return Err(invalid_argument("Missing quick command id"));
                }
                commands.retain(|c| c["id"] != *id);
            }
            Mutation::Upsert { command: c } => {
                bounded(&c.id, 80)?;
                bounded(&c.label, 80)?;
                let id = match c.id.trim() {
                    "" => "quick-command-1",
                    "default-pwd" | "default-git-status" => {
                        return Err(invalid_argument("Quick command cannot be normalized"));
                    }
                    id => id,
                };
                let mut scope = json!({"type":"global"});
                if let Some(Scope::Repo { repo_id }) = &c.scope {
                    bounded(repo_id, 200)?;
                    if !repo_id.trim().is_empty() {
                        scope = json!({"type":"repo","repoId":repo_id.trim()});
                    }
                }
                let mut item = json!({"id":id,"label":c.label.trim()});
                if c.scope.is_some() {
                    item["scope"] = scope;
                }
                match (
                    c.action.as_deref(),
                    &c.command,
                    c.append_enter,
                    &c.agent,
                    &c.prompt,
                ) {
                    (None | Some("terminal-command"), Some(body), Some(enter), None, None) => {
                        bounded(body, 4000)?;
                        item["command"] = json!(body.trim_end());
                        if c.action.is_some() {
                            item["action"] = json!("terminal-command");
                        }
                        item["appendEnter"] = json!(enter);
                    }
                    (Some("agent-prompt"), None, None, Some(agent), Some(prompt)) => {
                        if !matches!(
                            agent.as_str(),
                            "claude"
                                | "codebuddy"
                                | "openclaude"
                                | "codex"
                                | "trae"
                                | "opencode"
                                | "opencode2"
                                | "mimo-code"
                                | "minimax-code"
                                | "pi"
                                | "omp"
                                | "prime-agent"
                                | "qoder"
                                | "qoder-cn"
                                | "gemini"
                                | "antigravity"
                                | "command-code"
                                | "cursor"
                                | "droid"
                                | "hermes"
                                | "copilot"
                                | "grok"
                                | "devin"
                        ) {
                            return Err(invalid_argument("Agent does not support prompt commands"));
                        }
                        let text = prompt.trim_end();
                        if json!([{"type":"text","text":text}]).to_string().len() > 256 * 1024 {
                            return Err(invalid_argument("Quick command prompt exceeds limit"));
                        }
                        item["action"] = json!("agent-prompt");
                        item["agent"] = json!(agent);
                        item["prompt"] = json!(text);
                    }
                    _ => return Err(invalid_argument("Invalid quick command")),
                }
                if legacy {
                    let mut before = commands.iter().take_while(|v| v["id"] != id);
                    if !readable(&item)
                        || before.by_ref().filter(|v| readable(v)).count() >= 40
                        || commands.iter().any(|v| v["id"] == id && !readable(v))
                    {
                        return Err(invalid_argument(
                            "Update this Orca client to save this quick command. This version cannot display it in the saved list.",
                        ));
                    }
                }
                if let Some(old) = commands.iter_mut().find(|v| v["id"] == id) {
                    *old = item
                } else {
                    commands.push(item)
                }
            }
        }
        if serde_json::to_vec(commands)
            .map_err(|e| runtime_error(e.to_string()))?
            .len()
            > 4 * 1024 * 1024 - 128 * 1024
        {
            return Err(invalid_argument("Quick command list exceeds limit"));
        }
        Ok(())
    }
}
