//! Description of a project kept together with its code.
//!
//! The file names servers by their addresses. It contains no passwords, keys
//! or paths of this computer, so it may be shared in a repository.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::location::write_atomic;
use crate::model::{Profile, Project, Protocol, Target};
use crate::rules::RuleSet;
use crate::steps::Steps;
use crate::templates::Template;
use crate::{Error, Result, path as paths};

/// Name of the file in the main directory of a project.
pub const FILE: &str = "plikret.json";
const VERSION: u32 = 1;
const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Server {
    protocol: Protocol,
    host: String,
    port: u16,
    user: String,
}

impl Server {
    fn of(p: &Profile) -> Self {
        Self { protocol: p.protocol, host: p.host.clone(), port: p.port, user: p.user.clone() }
    }

    fn is(&self, p: &Profile) -> bool {
        self.protocol == p.protocol
            && self.host.eq_ignore_ascii_case(&p.host)
            && self.port == p.port
            && self.user == p.user
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    server: Server,
    root: String,
    #[serde(default)]
    rules: RuleSet,
    #[serde(default, skip_serializing_if = "Steps::is_empty")]
    steps: Steps,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    plikret: u32,
    name: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    targets: BTreeMap<String, Place>,
}

/// Project read from a file.
#[derive(Debug)]
pub struct Loaded {
    pub project: Project,
    /// Targets left out, because their servers are not in the site manager.
    pub missing: Vec<String>,
}

/// Writes the description next to the code.
pub fn save(project: &Project, profiles: &[Profile], file: &Path) -> Result<()> {
    let mut targets = BTreeMap::new();
    for (name, t) in &project.targets {
        let profile = profiles.iter().find(|p| p.id == t.profile);
        let profile = profile.ok_or_else(|| Error::NotFound(msg!("deploy.target_gone", target = name)))?;
        let place =
            Place { server: Server::of(profile), root: t.root.clone(), rules: t.rules.clone(), steps: t.steps.clone() };
        targets.insert(name.clone(), place);
    }
    let document =
        Document { plikret: VERSION, name: project.name.clone(), template: project.template.clone(), targets };
    let mut text = serde_json::to_string_pretty(&document)?;
    text.push('\n');
    write_atomic(file, text.as_bytes())?;
    Ok(())
}

/// Reads a description. The project gets a new identity and the directory of
/// this computer.
pub fn load(file: &Path, local_root: &Path, profiles: &[Profile]) -> Result<Loaded> {
    if std::fs::metadata(file)?.len() > LIMIT {
        return Err(Error::invalid(msg!("portable.large")));
    }
    let document: Document = serde_json::from_slice(&std::fs::read(file)?)?;
    if document.plikret != VERSION {
        return Err(Error::invalid(msg!("portable.version", version = document.plikret)));
    }
    let (mut targets, mut missing) = (BTreeMap::new(), Vec::new());
    for (name, place) in document.targets {
        place.rules.compile()?;
        place.steps.validate()?;
        let Some(profile) = profiles.iter().find(|p| place.server.is(p)) else {
            let s = &place.server;
            missing.push(format!("{name} ({}@{}:{})", s.user, s.host, s.port));
            continue;
        };
        let root = paths::normalize(&place.root)?;
        targets.insert(name, Target { profile: profile.id, root, rules: place.rules, steps: place.steps });
    }
    let template = document.template.filter(|id| Template::by_id(id).is_some());
    let local_root = local_root.to_string_lossy().into_owned();
    Ok(Loaded { project: Project { id: Uuid::new_v4(), name: document.name, local_root, template, targets }, missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_finds_its_server_on_another_computer() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let server = |name: &str, host: &str| {
            let mut p = Profile::new(name, Protocol::Sftp, host);
            p.user = "jan".into();
            p.auth = crate::model::Auth::Key { path: "C:/klucze/tajny".into() };
            p
        };
        let (shop, blog) = (server("Sklep", "shop.example.com"), server("Blog", "blog.example.com"));
        let target = |p: &Profile| Target {
            profile: p.id,
            root: "/www".into(),
            rules: Template::by_id("laravel").unwrap().rules(),
            steps: Steps { after: vec!["php artisan migrate --force".into()], ..Steps::default() },
        };
        let project = Project {
            id: Uuid::new_v4(),
            name: "sklep".into(),
            local_root: "D:/praca/sklep".into(),
            template: Some("laravel".into()),
            targets: [("prod".to_owned(), target(&shop)), ("blog".to_owned(), target(&blog))].into(),
        };
        save(&project, &[shop.clone(), blog.clone()], &file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        for private in ["klucze", "praca", &shop.id.to_string(), &project.id.to_string()] {
            assert!(!text.contains(private), "{private}");
        }

        let there = server("Inna nazwa", "SHOP.example.com");
        let loaded = load(&file, Path::new("E:/kod"), std::slice::from_ref(&there)).unwrap();
        assert_eq!(loaded.missing, ["blog (jan@blog.example.com:22)"]);
        assert_eq!((loaded.project.local_root.as_str(), loaded.project.targets.len()), ("E:/kod", 1));
        let (expected, found) = (target(&there), &loaded.project.targets["prod"]);
        assert_eq!((expected.profile, &expected.steps), (found.profile, &found.steps));

        std::fs::write(&file, text.replace("\"plikret\": 1", "\"plikret\": 2")).unwrap();
        assert!(load(&file, dir.path(), &[]).is_err());
    }
}
