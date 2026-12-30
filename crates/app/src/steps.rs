//! Editor of the steps that accompany a deployment, and their presentation.

use egui::{self, RichText, TextEdit, Ui};
use plikret_core::model::Deployment;
use plikret_core::plan::Plan;
use plikret_core::steps::{Check, Releases, Steps};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, t};

use crate::theme::{mono, palette};
use crate::widgets::{Kind, Tone, button, caption, field, hint, notice, switch};

/// Edited steps of one target; lists have one item in a line.
pub struct Form {
    before: String,
    after: String,
    live: String,
    url: String,
    status: String,
    contains: String,
    releases: bool,
    keep: String,
    shared: String,
}

impl Form {
    pub fn new(steps: &Steps) -> Self {
        let check = steps.check.clone().unwrap_or_default();
        let releases = steps.releases.clone().unwrap_or_default();
        Self {
            before: steps.before.join("\n"),
            after: steps.after.join("\n"),
            live: releases.live.join("\n"),
            url: check.url,
            status: check.status.map(|s| s.to_string()).unwrap_or_default(),
            contains: check.contains,
            releases: steps.releases.is_some(),
            keep: releases.keep.to_string(),
            shared: releases.shared.join("\n"),
        }
    }

    pub fn build(&self) -> Result<Steps> {
        let lines = |text: &str| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
        let status = match self.status.trim() {
            "" => None,
            text => Some(text.parse().map_err(|_| Error::invalid(msg!("app.bad_number", text)))?),
        };
        let releases = if self.releases {
            let keep = self.keep.trim();
            let keep = keep.parse().map_err(|_| Error::invalid(msg!("app.bad_number", text = keep)))?;
            Some(Releases { keep, shared: lines(&self.shared), live: lines(&self.live) })
        } else {
            None
        };
        let url = self.url.trim();
        let check = (!url.is_empty()).then(|| Check { url: url.into(), status, contains: self.contains.clone() });
        let steps = Steps { before: lines(&self.before), after: lines(&self.after), check, releases };
        steps.validate()?;
        Ok(steps)
    }

    /// Returns `true` when the steps should be saved.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        hint(ui, &t!("steps.hint"));
        ui.columns(2, |c| {
            lines(&mut c[0], &t!("steps.before"), &mut self.before);
            lines(&mut c[1], &t!("steps.after"), &mut self.after);
        });
        hint(ui, &t!("steps.no_undo"));
        ui.columns(3, |c| {
            field(&mut c[0], &t!("steps.check"), &mut self.url, false);
            field(&mut c[1], &t!("steps.contains"), &mut self.contains, false);
            field(&mut c[2], &t!("steps.status"), &mut self.status, false);
        });
        switch(ui, &mut self.releases, &t!("steps.use_releases"));
        if self.releases {
            hint(ui, &t!("steps.releases_hint"));
            ui.columns(3, |c| {
                lines(&mut c[0], &t!("steps.shared"), &mut self.shared);
                lines(&mut c[1], &t!("steps.live"), &mut self.live);
                field(&mut c[2], &t!("steps.keep"), &mut self.keep, false);
            });
        }
        button(ui, &t!("app.save"), Kind::Secondary).clicked()
    }
}

/// Text field with several lines and a label above it.
pub fn lines(ui: &mut Ui, label: &str, value: &mut String) {
    let name = caption(ui, label);
    let area = TextEdit::multiline(value).font(egui::TextStyle::Monospace).desired_rows(3);
    ui.add(area.desired_width(f32::INFINITY)).labelled_by(name.id);
}

/// Everything a plan does besides changing files.
pub fn planned(ui: &mut Ui, plan: &Plan) {
    let rows = plan.other_work();
    if rows.is_empty() {
        return;
    }
    let muted = palette(ui.ctx()).muted;
    egui::ScrollArea::vertical().id_salt("steps").max_height(120.0).auto_shrink([false, true]).show(ui, |ui| {
        for (label, text) in &rows {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).size(12.5).color(muted));
                ui.label(mono(&printable(text)));
            });
        }
    });
    if plan.steps.commands().next().is_some() {
        notice(ui, &t!("steps.no_undo"), Tone::Warn);
    }
}

/// Results of the steps, with the output of those that failed.
pub fn finished(ui: &mut Ui, done: &Deployment) {
    let p = palette(ui.ctx());
    for step in &done.steps {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(step.stage.label()).size(12.5).color(p.muted));
            ui.label(mono(&printable(&step.what)));
            if let Some(e) = &step.error {
                ui.label(RichText::new(printable(&e.to_string())).size(12.5).color(p.danger));
            }
        });
        if step.error.is_some() && !step.output.trim().is_empty() {
            egui::ScrollArea::vertical().id_salt(("output", &step.what)).max_height(120.0).show(ui, |ui| {
                step.output.trim().lines().for_each(|l| drop(ui.label(mono(&printable(l)))));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_keeps_all_steps() {
        let steps = Steps {
            before: vec!["php artisan down".into()],
            after: vec!["composer install".into(), "php artisan migrate --force".into()],
            check: Some(Check { url: "https://example.com/".into(), status: Some(200), contains: "Shop".into() }),
            releases: Some(Releases { keep: 3, shared: vec!["storage".into()], live: vec!["php artisan up".into()] }),
        };
        assert_eq!(Form::new(&steps).build().unwrap(), steps);
        assert_eq!(Form::new(&Steps::default()).build().unwrap(), Steps::default());
    }

    #[test]
    fn incorrect_numbers_are_reported() {
        let form = Form { url: "https://example.com".into(), status: "ok".into(), ..Form::new(&Steps::default()) };
        assert!(form.build().is_err());
        let form = Form { releases: true, keep: "0".into(), ..Form::new(&Steps::default()) };
        assert!(form.build().is_err());
    }
}
