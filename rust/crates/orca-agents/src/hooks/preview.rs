//! Bounded tool-input previews (mirrors `tool-input-preview.ts` for Claude and Codex tools).

use serde_json::Value;

pub(super) fn text<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key)?.as_str().filter(|v| !v.trim().is_empty())
}

pub(super) fn is_question_tool(name: Option<&str>) -> bool {
    let plain: String = name
        .unwrap_or_default()
        .chars()
        .take(64)
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    plain == "askuserquestion" || plain == "requestuserinput"
}

fn keys(tool: &str) -> &'static [&'static str] {
    match tool {
        "Read" | "Write" | "Edit" | "MultiEdit" => &["file_path", "filePath", "path"],
        "NotebookEdit" => &["notebook_path", "file_path", "path"],
        "Bash" => &["command"],
        "Glob" | "Grep" => &["pattern"],
        "WebFetch" => &["url"],
        "WebSearch" => &["query"],
        "Skill" => &["skill"],
        "AskUserQuestion" => &["questions", "question", "prompt", "message"],
        "exec_command" | "shell_command" => &["cmd", "command"],
        "apply_patch" | "view_image" => &["path", "file_path"],
        _ => &[],
    }
}

pub(super) fn tool_input(tool: Option<&str>, input: Option<&Value>) -> Option<String> {
    let input = input?;
    if let Some(s) = input.as_str() {
        return Some(s.to_owned());
    }
    let tool = tool?;
    for key in keys(tool) {
        if let Some(s) = text(input, key) {
            return Some(s.to_owned());
        }
        if *key == "questions"
            && let Some(list) = input.get(key).and_then(Value::as_array)
        {
            let joined: Vec<&str> = list
                .iter()
                .take(8)
                .filter_map(|q| text(q, "question"))
                .collect();
            if !joined.is_empty() {
                return Some(joined.join(", "));
            }
        }
    }
    // Codex apply_patch sends the whole patch as `command`; show its first path.
    (tool == "apply_patch")
        .then(|| text(input, "command"))
        .flatten()?
        .lines()
        .find_map(|line| {
            ["Add", "Update", "Delete"]
                .iter()
                .find_map(|op| line.strip_prefix(&format!("*** {op} File: ")))
        })
        .map(str::to_owned)
}
