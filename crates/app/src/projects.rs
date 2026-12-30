//! Projects: a local directory, its targets, rules and deployment.

use std::collections::BTreeMap;

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, Ui};
use plikret_core::model::{Profile, Project, Target};
use plikret_core::plan::Mode;
use plikret_core::rules::Rule;
use plikret_core::templates::{self, Template};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, path as paths, t};
use uuid::Uuid;

use crate::Action;
use crate::dialogs::{Confirmed, Dialog, modes};
use crate::engine::{Command, Engine};
use crate::files::environment;
use crate::sites::full_name;
use crate::theme::{mono, palette};
use crate::widgets::{Kind, Tone, button, button_if, card, choice, field, hint, input, title};

pub struct Projects {
    pub list: Vec<Project>,
    current: Option<Uuid>,
    mode: Mode,
    max_deletes: String,
    target: String,
    site: Option<Uuid>,
    root: String,
    pattern: String,
    protect: bool,
}

impl Default for Projects {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            current: None,
            mode: Mode::Update,
            max_deletes: String::new(),
            target: String::new(),
            site: None,
            root: String::new(),
            pattern: String::new(),
            protect: true,
        }
    }
}

impl Projects {
    #[cfg(feature = "screenshots")]
    pub fn select_first(&mut self) {
        self.current = self.list.first().map(|p| p.id);
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if button(ui, &t!("app.new_project"), Kind::Primary).clicked() {
                self.pick(engine, actions);
            }
            let items: Vec<_> = self.list.iter().map(|p| (Some(p.id), printable(&p.name))).collect();
            if !items.is_empty() {
                ui.scope(|ui| {
                    ui.set_width(320.0);
                    for (id, name) in items {
                        if ui.selectable_label(self.current == id, name).clicked() {
                            self.current = id;
                        }
                    }
                });
            }
        });
        let Some(project) = self.list.iter().find(|p| Some(p.id) == self.current).cloned() else {
            card(ui, |ui| {
                title(ui, &t!("app.projects_title"));
                hint(ui, &t!("app.projects_hint"));
            });
            return;
        };
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.details(ui, &project, engine, profiles, actions));
    }

    pub fn select(&mut self, id: Uuid) {
        self.current = Some(id);
    }

    /// Adds a project after its directory was chosen.
    pub fn pick(&mut self, engine: &Engine, actions: &mut Vec<Action>) {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else { return };
        match self.create(&dir, engine) {
            Ok(text) => actions.extend([Action::Toast(text, Tone::Info), Action::Reload]),
            Err(e) => actions.push(Action::after(Err::<(), Error>(e))),
        }
    }

    fn create(&mut self, dir: &std::path::Path, engine: &Engine) -> Result<String> {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.is_empty() || self.list.iter().any(|p| p.name == name) {
            return Err(Error::Conflict(msg!("cli.name_taken", name)));
        }
        let template = templates::detect(dir).or(Template::by_id("custom"));
        let project = Project {
            id: Uuid::new_v4(),
            name,
            local_root: dir.to_string_lossy().into_owned(),
            template: template.map(|t| t.id.into()),
            targets: BTreeMap::new(),
        };
        engine.store.save_project(&project)?;
        self.current = Some(project.id);
        Ok(template.map(|t| format!("{}. {}", t.name(), t.hint())).unwrap_or_default())
    }

    fn details(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        engine: &Engine,
        profiles: &[Profile],
        actions: &mut Vec<Action>,
    ) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, &printable(&project.name));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, &t!("app.delete_project"), Kind::Ghost).clicked() {
                        let text = t!("cli.remove_question", name = project.name);
                        actions.push(Action::ask(Dialog::confirm(text, None, Confirmed::DeleteProject(project.id))));
                    }
                });
            });
            hint(ui, &project.local_root);
            if let Some(t) = project.template.as_deref().and_then(Template::by_id) {
                hint(ui, &format!("{}. {}", t.name(), t.hint()));
            }
            ui.columns(2, |c| {
                choice(&mut c[0], &t!("app.sync_mode"), &mut self.mode, &modes());
                if self.mode == Mode::Mirror {
                    field(&mut c[1], &t!("app.max_deletes"), &mut self.max_deletes, false);
                }
            });
        });
        for (name, target) in &project.targets {
            self.target(ui, project, name, target, engine, profiles, actions);
        }
        card(ui, |ui| {
            title(ui, &t!("app.new_target"));
            ui.columns(3, |c| {
                field(&mut c[0], &t!("app.target_name"), &mut self.target, false);
                let items: Vec<_> = profiles.iter().map(|p| (Some(p.id), printable(&full_name(p)))).collect();
                choice(&mut c[1], &t!("app.site"), &mut self.site, &items);
                field(&mut c[2], &t!("app.remote_root"), &mut self.root, false);
            });
            let ready = !self.target.trim().is_empty() && self.root.starts_with('/');
            if let (true, Some(site)) =
                (button_if(ui, ready && self.site.is_some(), &t!("app.add"), Kind::Secondary).clicked(), self.site)
            {
                let done = self.add_target(project, site, engine);
                if done.is_ok() {
                    self.target.clear();
                    self.root.clear();
                }
                actions.push(Action::after(done));
            }
        });
    }

    fn add_target(&self, project: &Project, site: Uuid, engine: &Engine) -> Result<()> {
        let mut p = project.clone();
        let name = self.target.trim().to_owned();
        if p.targets.contains_key(&name) {
            return Err(Error::Conflict(msg!("cli.name_taken", name)));
        }
        let rules = p.template.as_deref().and_then(Template::by_id).map(Template::rules).unwrap_or_default();
        p.targets.insert(name, Target { profile: site, root: paths::normalize(&self.root)?, rules });
        engine.store.save_project(&p)
    }

    #[expect(clippy::too_many_arguments)]
    fn target(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        name: &str,
        target: &Target,
        engine: &Engine,
        profiles: &[Profile],
        actions: &mut Vec<Action>,
    ) {
        card(ui, |ui| {
            let site = profiles.iter().find(|p| p.id == target.profile);
            let mut compare = false;
            ui.horizontal(|ui| {
                title(ui, &printable(name));
                if let Some(p) = site {
                    environment(ui, p.environment);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    compare = button(ui, &t!("app.compare"), Kind::Secondary).clicked();
                    if let Some(p) = site {
                        let place = format!("{}: {}", printable(&full_name(p)), printable(&target.root));
                        let text = RichText::new(&place).size(12.5).color(palette(ui.ctx()).muted);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(text).truncate()).on_hover_text(place);
                        });
                    }
                });
            });
            if compare {
                match self.max_deletes.trim().parse().or_else(|e| {
                    if self.max_deletes.trim().is_empty() || self.mode != Mode::Mirror { Ok(0) } else { Err(e) }
                }) {
                    Ok(max_deletes) => actions.push(Action::Send(Command::Deploy {
                        project: project.id,
                        target: name.into(),
                        mode: self.mode,
                        max_deletes,
                    })),
                    Err(_) => {
                        let text = msg!("app.bad_number", text = self.max_deletes).to_string();
                        actions.push(Action::ask(Dialog::problem(text)));
                    }
                }
            }
            egui::CollapsingHeader::new(t!(
                "app.rules",
                count = target.rules.protect.len() + target.rules.exclude.len()
            ))
            .id_salt(name)
            .show(ui, |ui| {
                self.rules(ui, project, name, target, engine, actions);
            });
        });
    }

    fn rules(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        name: &str,
        target: &Target,
        engine: &Engine,
        actions: &mut Vec<Action>,
    ) {
        let p = palette(ui.ctx());
        let lists =
            [(true, t!("cli.protected"), &target.rules.protect), (false, t!("cli.excluded"), &target.rules.exclude)];
        for (protects, label, rules) in lists {
            for rule in rules {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&label).size(12.5).color(if protects { p.warn } else { p.muted }));
                    ui.label(mono(&printable(&rule.pattern)));
                    hint(ui, &printable(&rule.reason.to_string()));
                    if button(ui, &t!("app.remove"), Kind::Ghost).clicked() {
                        let pattern = rule.pattern.clone();
                        if protects {
                            let text = t!("cli.unprotect_question", pattern);
                            let change = Confirmed::Unprotect { project: project.id, target: name.into(), pattern };
                            actions.push(Action::ask(Dialog::confirm(text, None, change)));
                        } else {
                            actions.push(Action::after(edit_rules(engine, project.id, name, |t| {
                                t.rules.exclude.retain(|r| r.pattern != pattern);
                            })));
                        }
                    }
                });
            }
        }
        ui.horizontal(|ui| {
            ui.add(input(&mut self.pattern).hint_text(t!("app.pattern")).desired_width(220.0));
            ui.selectable_value(&mut self.protect, true, t!("cli.protected"));
            ui.selectable_value(&mut self.protect, false, t!("cli.excluded"));
            if button_if(ui, !self.pattern.trim().is_empty(), &t!("app.add"), Kind::Secondary).clicked() {
                let rule = Rule::new(self.pattern.trim(), "");
                let protect = self.protect;
                let done = edit_rules(engine, project.id, name, |t| {
                    let list = if protect { &mut t.rules.protect } else { &mut t.rules.exclude };
                    list.retain(|r| r.pattern != rule.pattern);
                    list.push(rule);
                });
                if done.is_ok() {
                    self.pattern.clear();
                }
                actions.push(Action::after(done));
            }
        });
    }
}

/// Changes rules of the stored project, unless they become incorrect.
pub fn edit_rules(engine: &Engine, project: Uuid, target: &str, change: impl FnOnce(&mut Target)) -> Result<()> {
    let mut p = engine.store.find_project(&project.to_string())?;
    let t = p.targets.get_mut(target).ok_or_else(|| Error::NotFound(msg!("deploy.target_gone", target)))?;
    change(t);
    t.rules.compile()?;
    engine.store.save_project(&p)
}
