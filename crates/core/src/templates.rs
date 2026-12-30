//! Default rules for common PHP projects.

use std::path::Path;

use crate::i18n::Message;
use crate::rules::{Rule, RuleSet};

pub struct Template {
    pub id: &'static str,
    name: &'static str,
    hint: &'static str,
    protect: &'static [(&'static str, &'static str)],
    exclude: &'static [(&'static str, &'static str)],
}

const COMMON_PROTECT: &[(&str, &str)] = &[
    (".env*", "rule.env"),
    ("**/*.key", "rule.key"),
    ("**/*.pem", "rule.pem"),
    ("**/.htaccess", "rule.hosting"),
    ("**/web.config", "rule.hosting"),
];
const COMMON_EXCLUDE: &[(&str, &str)] = &[
    (".git", "rule.git"),
    (".idea", "rule.editor"),
    (".vscode", "rule.editor"),
    ("**/node_modules", "rule.build"),
    ("**/*.plikret-part", "rule.part"),
    ("**/.DS_Store", "rule.system"),
    ("**/Thumbs.db", "rule.system"),
];

pub const TEMPLATES: &[Template] = &[
    Template {
        id: "laravel",
        name: "Laravel",
        hint: "template.laravel_hint",
        protect: &[
            ("storage", "rule.storage"),
            ("public/storage", "rule.storage_link"),
            ("auth.json", "rule.composer"),
        ],
        exclude: &[
            ("bootstrap/cache/*.php", "rule.config_cache"),
            ("tests", "rule.tests"),
            ("public/hot", "rule.vite"),
        ],
    },
    Template {
        id: "wordpress",
        name: "WordPress",
        hint: "template.wordpress_hint",
        protect: &[
            ("wp-config.php", "rule.database"),
            ("wp-content/uploads", "rule.media"),
            ("wp-content/backup*", "rule.backups"),
            ("wp-content/updraft", "rule.backups"),
        ],
        exclude: &[("wp-content/cache", "rule.cache"), ("wp-content/upgrade", "rule.upgrade")],
    },
    Template {
        id: "prestashop",
        name: "PrestaShop",
        hint: "template.prestashop_hint",
        protect: &[
            ("app/config/parameters.php", "rule.database"),
            ("app/config/parameters.yml", "rule.database"),
            ("config/settings.inc.php", "rule.old_config"),
            ("img", "rule.photos"),
            ("upload", "rule.uploads"),
            ("download", "rule.virtual"),
        ],
        exclude: &[("var/cache", "rule.cache"), ("var/logs", "rule.logs"), ("cache", "rule.old_cache")],
    },
    Template { id: "custom", name: "template.custom", hint: "template.custom_hint", protect: &[], exclude: &[] },
];

impl Template {
    /// Product name, or the translated name of the general template.
    pub fn name(&self) -> String {
        if self.name.contains('.') { Message::new(self.name).to_string() } else { self.name.to_owned() }
    }

    pub fn hint(&self) -> String {
        Message::new(self.hint).to_string()
    }

    pub fn by_id(id: &str) -> Option<&'static Self> {
        TEMPLATES.iter().find(|t| t.id == id)
    }

    pub fn rules(&self) -> RuleSet {
        let build = |own: &[(&'static str, &'static str)], common: &[(&'static str, &'static str)]| {
            own.iter().chain(common).map(|(p, r)| Rule::new(p, Message::new(*r))).collect()
        };
        RuleSet { protect: build(self.protect, COMMON_PROTECT), exclude: build(self.exclude, COMMON_EXCLUDE) }
    }
}

/// Recognises a project by characteristic files; `None` leaves the choice to the user.
pub fn detect(root: &Path) -> Option<&'static Template> {
    let has = |p: &str| root.join(p).exists();
    let id = if has("artisan") && has("bootstrap/app.php") {
        "laravel"
    } else if has("wp-includes/version.php") || has("wp-content") {
        "wordpress"
    } else if has("classes/PrestaShopAutoload.php") || has("config/defines.inc.php") {
        "prestashop"
    } else {
        return None;
    };
    Template::by_id(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_keep_server_configuration_and_user_content() {
        let cases = [
            ("laravel", ".env"),
            ("laravel", "storage/app/invoice.pdf"),
            ("wordpress", "wp-config.php"),
            ("wordpress", "wp-content/uploads/2026/a.jpg"),
            ("prestashop", "app/config/parameters.php"),
            ("prestashop", "img/p/1/1.jpg"),
        ];
        for (id, path) in cases {
            let rules = Template::by_id(id).unwrap().rules().compile().unwrap();
            assert!(rules.protected(path).is_some(), "{id}: {path}");
        }
        for t in TEMPLATES {
            let rules = t.rules().compile().unwrap();
            assert!(rules.excluded(".git/config").is_some());
            assert!(
                rules.protected("vendor/autoload.php").is_none() && rules.excluded("vendor/autoload.php").is_none()
            );
        }
    }
}
