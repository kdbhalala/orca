//! Builds the `clap::Command` tree from `generated_specs::COMMAND_SPECS`.

use std::collections::{BTreeMap, HashMap};

use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::generated_specs::{CLI_BOOLEAN_FLAGS, COMMAND_SPECS, CommandSpecDef};

#[derive(Default)]
struct Node {
    spec: Option<&'static CommandSpecDef>,
    children: BTreeMap<&'static str, Node>,
    aliases: Vec<(&'static str, Vec<&'static str>)>,
}

/// Parsed command invocation extracted from clap matches.
pub struct ParsedInvocation {
    /// Canonical command path (e.g. `["terminal", "list"]`).
    pub path: Vec<String>,
    /// True if the command path matches a known spec in `COMMAND_SPECS`.
    pub known: bool,
    /// Global `--json` flag.
    pub json: bool,
    /// All parsed flags (last value wins for single flags; joined or first via `raw_values`).
    pub flags: HashMap<String, FlagValue>,
    /// Trailing args for passthrough commands (e.g. `claude-teams`).
    #[allow(dead_code)]
    pub passthrough_args: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum FlagValue {
    Bool(bool),
    Str(String),
    List(Vec<String>),
}

impl ParsedInvocation {
    pub fn get_str(&self, name: &str) -> Option<&str> {
        match self.flags.get(name) {
            Some(FlagValue::Str(s)) => Some(s.as_str()),
            Some(FlagValue::List(v)) => v.last().map(String::as_str),
            _ => None,
        }
    }

    pub fn get_bool(&self, name: &str) -> bool {
        matches!(self.flags.get(name), Some(FlagValue::Bool(true)))
    }
}

fn is_boolean_flag(spec: &CommandSpecDef, flag: &str) -> bool {
    if spec.boolean_flags.contains(&flag) {
        return true;
    }
    if spec.value_flags.contains(&flag) {
        return false;
    }
    CLI_BOOLEAN_FLAGS.contains(&flag)
}

/// Builds the full clap root command directly from `COMMAND_SPECS`.
pub fn build_root_command() -> Command {
    let mut root = Node::default();
    for spec in COMMAND_SPECS {
        insert_path(&mut root, spec.path, spec);
        for alias in spec.aliases {
            if alias.len() == spec.path.len()
                && alias[..alias.len() - 1] == spec.path[..spec.path.len() - 1]
            {
                // Same parent group: register as clap visible alias or extra node pointing to spec.
                let mut cur = &mut root;
                for seg in &alias[..alias.len() - 1] {
                    cur = cur.children.entry(*seg).or_default();
                }
                cur.aliases
                    .push((alias[alias.len() - 1], spec.path.to_vec()));
            } else {
                insert_path(&mut root, alias, spec);
            }
        }
    }

    let mut cmd = Command::new("orca")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Orca CLI")
        .subcommand_required(false)
        .allow_external_subcommands(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Emit JSON output"),
        )
        .arg(
            Arg::new("environment")
                .long("environment")
                .global(true)
                .value_name("env")
                .help("Target remote environment"),
        )
        .arg(
            Arg::new("pairing-code")
                .long("pairing-code")
                .global(true)
                .value_name("code")
                .help("Pairing code for remote runtime"),
        );

    for (name, child) in root.children {
        cmd = cmd.subcommand(build_subcommand(name, child));
    }
    cmd
}

fn insert_path(root: &mut Node, path: &'static [&'static str], spec: &'static CommandSpecDef) {
    let mut cur = root;
    for seg in path {
        cur = cur.children.entry(*seg).or_default();
    }
    cur.spec = Some(spec);
}

fn build_subcommand(name: &'static str, node: Node) -> Command {
    let mut cmd = Command::new(name)
        .allow_external_subcommands(true)
        .args_conflicts_with_subcommands(false);

    if let Some(spec) = node.spec {
        cmd = cmd.about(spec.summary).override_usage(spec.usage);
        if spec.hidden {
            cmd = cmd.hide(true);
        }
        let mut after_help = String::new();
        if !spec.notes.is_empty() {
            after_help.push_str("Notes:\n");
            for note in spec.notes {
                after_help.push_str("  ");
                after_help.push_str(note);
                after_help.push('\n');
            }
        }
        if !spec.examples.is_empty() {
            if !after_help.is_empty() {
                after_help.push('\n');
            }
            after_help.push_str("Examples:\n");
            for ex in spec.examples {
                after_help.push_str("  ");
                after_help.push_str(ex);
                after_help.push('\n');
            }
        }
        if !after_help.is_empty() {
            cmd = cmd.after_help(after_help);
        }

        if spec.passthrough {
            cmd = cmd.trailing_var_arg(true).arg(
                Arg::new("__passthrough")
                    .num_args(0..)
                    .allow_hyphen_values(true)
                    .hide(true),
            );
        } else {
            for &flag in spec.allowed_flags {
                // Global flags are already attached on root; clap owns `--help`.
                if matches!(flag, "help" | "json" | "environment" | "pairing-code") {
                    continue;
                }
                let is_bool = is_boolean_flag(spec, flag);
                let is_repeat = spec.repeatable_flags.contains(&flag);
                let mut arg = Arg::new(flag).long(flag);
                if is_bool {
                    arg = arg.action(ArgAction::SetTrue);
                } else if is_repeat {
                    arg = arg
                        .action(ArgAction::Append)
                        .allow_hyphen_values(true)
                        .value_name(flag);
                } else {
                    arg = arg
                        .action(ArgAction::Set)
                        .allow_hyphen_values(true)
                        .value_name(flag);
                }
                cmd = cmd.arg(arg);
            }
            for (idx, &(pos, arg_id)) in spec.positional_args.iter().enumerate() {
                // Use pre-generated `__pos_<name>` id so positional args never collide with `--<name>`.
                let is_last = idx + 1 == spec.positional_args.len();
                let mut arg = Arg::new(arg_id).value_name(pos).allow_hyphen_values(true);
                if is_last && spec.variadic_positional {
                    arg = arg.num_args(0..);
                }
                cmd = cmd.arg(arg);
            }
        }
    }

    // Add same-parent aliases as subcommands so clap matches them without losing canonical paths.
    let mut visible_aliases: Vec<&'static str> = Vec::new();
    for (alias_name, _) in &node.aliases {
        visible_aliases.push(*alias_name);
    }

    for (child_name, child_node) in node.children {
        let mut sub = build_subcommand(child_name, child_node);
        // Attach aliases referencing this child.
        for (alias_name, target_path) in &node.aliases {
            if target_path.last() == Some(&child_name) {
                sub = sub.alias(*alias_name);
            }
        }
        cmd = cmd.subcommand(sub);
    }
    let _ = visible_aliases;
    cmd
}

/// Walks clap `ArgMatches` back into a canonical `ParsedInvocation`.
pub fn extract_invocation(matches: &ArgMatches) -> ParsedInvocation {
    let mut path = Vec::new();
    let mut cur = matches;
    let json = matches.get_flag("json");

    while let Some((sub_name, sub_matches)) = cur.subcommand() {
        path.push(sub_name.to_owned());
        cur = sub_matches;
    }

    let spec = find_spec_by_path(&path);
    let mut flags = HashMap::new();
    let mut passthrough_args = Vec::new();

    if let Some(env_val) = matches.get_one::<String>("environment") {
        flags.insert("environment".to_owned(), FlagValue::Str(env_val.clone()));
    }
    if let Some(pair_val) = matches.get_one::<String>("pairing-code") {
        flags.insert("pairing-code".to_owned(), FlagValue::Str(pair_val.clone()));
    }
    if json {
        flags.insert("json".to_owned(), FlagValue::Bool(true));
    }

    if let Some(s) = spec {
        if s.passthrough {
            if let Some(vals) = cur.get_many::<String>("__passthrough") {
                passthrough_args.extend(vals.cloned());
            }
        } else {
            for &flag in s.allowed_flags {
                if matches!(flag, "help" | "json" | "environment" | "pairing-code") {
                    continue;
                }
                if is_boolean_flag(s, flag) {
                    if cur.try_get_one::<bool>(flag).ok().flatten() == Some(&true) {
                        flags.insert(flag.to_owned(), FlagValue::Bool(true));
                    }
                } else if s.repeatable_flags.contains(&flag) {
                    if let Ok(Some(vals)) = cur.try_get_many::<String>(flag) {
                        flags.insert(flag.to_owned(), FlagValue::List(vals.cloned().collect()));
                    }
                } else if let Ok(Some(val)) = cur.try_get_one::<String>(flag) {
                    flags.insert(flag.to_owned(), FlagValue::Str(val.clone()));
                }
            }
            for &(pos, arg_id) in s.positional_args {
                if s.variadic_positional {
                    if let Ok(Some(vals)) = cur.try_get_many::<String>(arg_id) {
                        flags
                            .entry(pos.to_owned())
                            .or_insert_with(|| FlagValue::List(vals.cloned().collect()));
                    }
                } else if let Ok(Some(val)) = cur.try_get_one::<String>(arg_id) {
                    flags
                        .entry(pos.to_owned())
                        .or_insert_with(|| FlagValue::Str(val.clone()));
                }
            }
        }
        return ParsedInvocation {
            path: s.path.iter().map(|p| (*p).to_owned()).collect(),
            known: true,
            json,
            flags,
            passthrough_args,
        };
    }

    ParsedInvocation {
        path,
        known: false,
        json,
        flags,
        passthrough_args,
    }
}

fn find_spec_by_path(path: &[String]) -> Option<&'static CommandSpecDef> {
    COMMAND_SPECS.iter().find(|spec| {
        path_eq(spec.path, path) || spec.aliases.iter().any(|alias| path_eq(alias, path))
    })
}

fn path_eq(spec_path: &[&str], input: &[String]) -> bool {
    spec_path.len() == input.len()
        && spec_path
            .iter()
            .zip(input.iter())
            .all(|(a, b)| *a == b.as_str())
}
