//! `propose_skill`: the model writes a skill it thinks would help next
//! time, and it is saved only when the user says yes, as in Jonaki. It
//! loads from the next session, because the system prompt stays fixed
//! within one.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::required_str;
use crate::paths;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct ProposeSkill;

impl Tool for ProposeSkill {
    fn name(&self) -> &'static str {
        "propose_skill"
    }

    fn description(&self) -> &'static str {
        "Propose a skill: reusable instructions for a task that will come up again. \
         The user sees it and decides whether to save it."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Lowercase words joined by hyphens, such as release-notes" },
                "description": { "type": "string", "description": "One sentence: what it does and when to use it" },
                "instructions": { "type": "string", "description": "The skill's body in Markdown" },
                "scope": { "type": "string", "enum": ["user", "project"], "description": "user (default): every project; project: this one" },
            },
            "required": ["name", "description", "instructions"],
        })
    }

    /// The question shows the whole skill. The effect is Execute, not Edit,
    /// so accepting edits does not let skills in without being read.
    fn request(&self, arguments: &Value) -> Request {
        let name = arguments["name"].as_str().unwrap_or_default();
        let place = if arguments["scope"] == "project" {
            format!(".prodip/skills/{name}/SKILL.md")
        } else {
            format!("~/.config/prodip/skills/{name}/SKILL.md")
        };
        let file = skill_file(
            name,
            &text(arguments, "description"),
            &text(arguments, "instructions"),
        );
        Request {
            tool: "ProposeSkill".to_string(),
            subject: format!("{place}\n\n{file}"),
            effect: Effect::Execute,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match save(&arguments, context).await {
                Ok(path) => ToolOutput::text(format!(
                    "Saved {}; it loads from the next session.",
                    path.display()
                )),
                Err(message) => ToolOutput::error(message),
            }
        })
    }
}

async fn save(arguments: &Value, context: &ToolContext) -> Result<PathBuf, String> {
    let name = required_str(arguments, "name")?;
    check_name(name)?;
    let description = required_str(arguments, "description")?;
    let instructions = required_str(arguments, "instructions")?;
    let skills_dir = if arguments["scope"] == "project" {
        context.project_dir.join(".prodip/skills")
    } else {
        paths::config_dir()
            .map_err(|error| error.to_string())?
            .join("skills")
    };
    let path = skills_dir.join(name).join("SKILL.md");
    if path.exists() {
        return Err(format!(
            "{} exists already; pick another name",
            path.display()
        ));
    }
    let dir = skills_dir.join(name);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("creating {}: {error}", dir.display()))?;
    tokio::fs::write(&path, skill_file(name, description, instructions))
        .await
        .map_err(|error| format!("writing {}: {error}", path.display()))?;
    Ok(path)
}

/// Agent Skills names: lowercase letters, digits and hyphens, at most 64.
fn check_name(name: &str) -> Result<(), String> {
    let allowed = |character: char| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    };
    if name.is_empty() || name.len() > 64 || !name.chars().all(allowed) || name.starts_with('-') {
        return Err(format!(
            "\"{name}\" is not a skill name: use lowercase words joined by hyphens"
        ));
    }
    Ok(())
}

/// The description is kept on one line so the frontmatter stays valid.
fn skill_file(name: &str, description: &str, instructions: &str) -> String {
    let description = description.replace('\n', " ");
    format!(
        "---\nname: {name}\ndescription: {description}\n---\n\n{}\n",
        instructions.trim()
    )
}

fn text(arguments: &Value, key: &str) -> String {
    arguments[key].as_str().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_agent_skills() {
        assert!(check_name("release-notes").is_ok());
        assert!(check_name("Release Notes").is_err());
        assert!(check_name("../etc").is_err());
    }

    #[test]
    fn the_file_has_frontmatter_and_the_body() {
        assert_eq!(
            skill_file("a", "Does a.\nWhen b.", "Step one.\n"),
            "---\nname: a\ndescription: Does a. When b.\n---\n\nStep one.\n"
        );
    }
}
