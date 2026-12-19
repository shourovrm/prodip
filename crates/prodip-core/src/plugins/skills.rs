//! Skills in the Agent Skills format (agentskills.io): a folder with a
//! `SKILL.md` whose frontmatter gives a name and a description. Only the
//! name and description go into the prompt; the model reads the file when it
//! needs the skill. Skills written for Claude Code work unchanged.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Plugin, content_dirs, frontmatter_value, subfolders};
use crate::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The `SKILL.md` file.
    pub path: PathBuf,
}

/// Where skills are looked for, in order of precedence: Prodip's own
/// `skills/`, `~/.claude/skills`, each enabled plugin's `skills/`, and, in a
/// trusted project, `.prodip/skills` and `.claude/skills`.
///
/// # Errors
/// Fails when no home folder is known.
pub fn skill_dirs(project_dir: &Path, trusted: bool, plugins: &[Plugin]) -> Result<Vec<PathBuf>> {
    content_dirs("skills", project_dir, trusted, plugins)
}

/// The skills, without those in `claude_dir` (`~/.claude/skills`) whose name
/// is not in `chosen`. Claude Code users often have many skills there, and
/// each one's description costs prompt tokens in every request.
#[must_use]
pub fn keep_chosen_claude_skills(
    skills: Vec<Skill>,
    claude_dir: &Path,
    chosen: &[String],
) -> Vec<Skill> {
    skills
        .into_iter()
        .filter(|skill| !skill.path.starts_with(claude_dir) || chosen.contains(&skill.name))
        .collect()
}

/// Every `<dir>/<skill>/SKILL.md`. A name seen twice keeps the first, so an
/// earlier folder wins. A folder without `SKILL.md` is not a skill.
///
/// # Errors
/// Fails when a folder that exists or a `SKILL.md` cannot be read.
pub fn discover(dirs: &[PathBuf]) -> Result<Vec<Skill>> {
    let mut seen = BTreeSet::new();
    let mut skills = Vec::new();
    for dir in dirs {
        for folder in subfolders(dir)? {
            let Some(skill) = read_skill(&folder)? else {
                continue;
            };
            if seen.insert(skill.name.clone()) {
                skills.push(skill);
            }
        }
    }
    Ok(skills)
}

fn read_skill(folder: &Path) -> Result<Option<Skill>> {
    let path = folder.join("SKILL.md");
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    let folder_name = folder
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(Some(Skill {
        name: frontmatter_value(&text, "name").unwrap_or(folder_name),
        description: frontmatter_value(&text, "description").unwrap_or_default(),
        path,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::temp_dir;

    #[test]
    fn the_first_folder_wins_a_name() {
        let root = temp_dir("skills");
        let first = root.join("first");
        let second = root.join("second");
        for (dir, description) in [(&first, "From first"), (&second, "From second")] {
            fs::create_dir_all(dir.join("review")).unwrap();
            let text = format!("---\nname: review\ndescription: {description}\n---\nSteps\n");
            fs::write(dir.join("review/SKILL.md"), text).unwrap();
        }
        fs::create_dir_all(second.join("deploy")).unwrap();
        fs::write(
            second.join("deploy/SKILL.md"),
            "---\ndescription: 'Ships it'\n---\n",
        )
        .unwrap();
        fs::create_dir_all(second.join("not-a-skill")).unwrap();

        let skills = discover(&[first.clone(), second.clone(), root.join("missing")]).unwrap();
        assert_eq!(
            skills,
            [
                Skill {
                    name: "review".into(),
                    description: "From first".into(),
                    path: first.join("review/SKILL.md")
                },
                Skill {
                    name: "deploy".into(),
                    description: "Ships it".into(),
                    path: second.join("deploy/SKILL.md")
                },
            ]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn project_folders_come_only_when_trusted() {
        let plugin = Plugin {
            name: "p".into(),
            dir: PathBuf::from("/plugins/p"),
            manifest: super::super::Manifest::default(),
            enabled: true,
        };
        let disabled = Plugin {
            name: "q".into(),
            dir: PathBuf::from("/plugins/q"),
            enabled: false,
            ..plugin.clone()
        };
        let project = Path::new("/work/app");
        let untrusted = skill_dirs(project, false, &[plugin.clone(), disabled.clone()]).unwrap();
        assert_eq!(untrusted[2..], [PathBuf::from("/plugins/p/skills")]);
        let trusted = skill_dirs(project, true, &[plugin, disabled]).unwrap();
        assert_eq!(
            trusted[3..],
            [
                PathBuf::from("/work/app/.prodip/skills"),
                PathBuf::from("/work/app/.claude/skills")
            ]
        );
        assert!(trusted[1].ends_with(".claude/skills"));
    }

    #[test]
    fn only_chosen_claude_skills_are_kept() {
        let skill = |path: &str| Skill {
            name: Path::new(path)
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into(),
            description: String::new(),
            path: PathBuf::from(path),
        };
        let skills = vec![
            skill("/h/.claude/skills/simplify/SKILL.md"),
            skill("/h/.claude/skills/reddit/SKILL.md"),
            skill("/h/.config/prodip/skills/new-project/SKILL.md"),
        ];
        let kept = keep_chosen_claude_skills(
            skills,
            Path::new("/h/.claude/skills"),
            &["simplify".to_string()],
        );
        let names: Vec<&str> = kept.iter().map(|skill| skill.name.as_str()).collect();
        assert_eq!(names, ["simplify", "new-project"]);
    }
}
