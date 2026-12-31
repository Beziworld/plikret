//! Settings of connections and of copying files.

use egui::{TextEdit, Ui};
use plikret_core::connection::{self, FtpMode, FtpProxy, FtpProxyKind, Proxy, ProxyKind, Reach};
use plikret_core::manner::{self, Existing, TransferType, Types};
use plikret_core::{Error, Result, msg, t};
use zeroize::Zeroizing;

use crate::Action;
use crate::engine::Engine;
use crate::widgets::{Kind, button, caption, choice, field, hint, switch, title};

/// Address and login of a proxy while they are being edited.
#[derive(Default)]
struct Address {
    host: String,
    port: String,
    user: String,
    /// New password; an empty field keeps the saved one.
    password: Zeroizing<String>,
    has_password: bool,
}

impl Address {
    fn new(engine: &Engine, host: &str, port: u16, user: &str, secret: &str) -> Self {
        Self {
            host: host.into(),
            port: if port == 0 { String::new() } else { port.to_string() },
            user: user.into(),
            password: Zeroizing::default(),
            has_password: engine.vault().contains(secret),
        }
    }

    fn show(&mut self, ui: &mut Ui, with_password: bool) {
        ui.columns(2, |c| {
            field(&mut c[0], &t!("app.host"), &mut self.host, false);
            field(&mut c[1], &t!("app.port"), &mut self.port, false);
        });
        ui.columns(2, |c| {
            field(&mut c[0], &t!("app.user"), &mut self.user, false);
            if with_password {
                let label = if self.has_password { t!("app.password_saved") } else { t!("app.password") };
                field(&mut c[1], &label, &mut self.password, true);
            }
        });
    }

    fn port(&self) -> Result<u16> {
        self.port.trim().parse().map_err(|_| Error::invalid(msg!("profile.bad_port")))
    }

    /// Saves the password, or removes one that is no longer needed.
    fn save(&mut self, engine: &Engine, secret: &str, needed: bool) -> Result<()> {
        let mut vault = engine.vault();
        if !needed {
            if vault.contains(secret) {
                vault.remove(secret)?;
            }
        } else if !self.password.is_empty() {
            vault.put(secret, &self.password)?;
        }
        self.password = Zeroizing::default();
        self.has_password = vault.contains(secret);
        Ok(())
    }
}

pub struct Network {
    ftp_active: bool,
    /// External address and ports of data connections in the active mode.
    reach: [String; 2],
    kind: ProxyKind,
    proxy: Address,
    ftp_kind: FtpProxyKind,
    ftp_proxy: Address,
    commands: String,
    types: Types,
    extensions: String,
    upload: Existing,
    download: Existing,
}

impl Network {
    pub fn load(engine: &Engine) -> Result<Self> {
        let store = &engine.store;
        let proxy: Proxy = store.setting(connection::PROXY)?.unwrap_or_default();
        let ftp: FtpProxy = store.setting(connection::FTP_PROXY)?.unwrap_or_default();
        let types: Types = store.setting(manner::TYPES)?.unwrap_or_default();
        let reach: Reach = store.setting(connection::FTP_REACH)?.unwrap_or_default();
        Ok(Self {
            reach: [reach.address.map(|a| a.to_string()).unwrap_or_default(), reach.ports_text()],
            ftp_active: store.setting(connection::FTP_ACTIVE)?.unwrap_or(false),
            kind: proxy.kind,
            proxy: Address::new(engine, &proxy.host, proxy.port, &proxy.user, Proxy::SECRET),
            ftp_kind: ftp.kind,
            ftp_proxy: Address::new(engine, &ftp.host, ftp.port, &ftp.user, FtpProxy::SECRET),
            commands: ftp.commands,
            extensions: types.extensions.join(" "),
            types,
            upload: store.setting(manner::EXISTING_UPLOAD)?.unwrap_or_default(),
            download: store.setting(manner::EXISTING_DOWNLOAD)?.unwrap_or_default(),
        })
    }

    /// Fills the form with every kind of field.
    #[cfg(feature = "screenshots")]
    pub fn show_example(&mut self) {
        self.types.mode = TransferType::Auto;
        self.reach = ["203.0.113.7".into(), "50000-50100".into()];
        self.kind = ProxyKind::Socks5;
        self.ftp_kind = FtpProxyKind::Custom;
        "proxy.example".clone_into(&mut self.proxy.host);
    }

    #[cfg(feature = "screenshots")]
    pub fn is_example(&self) -> bool {
        self.ftp_kind == FtpProxyKind::Custom
    }

    pub fn transfer_type(&self) -> TransferType {
        self.types.mode
    }

    pub fn set_type(&mut self, mode: TransferType, engine: &Engine) -> Result<()> {
        self.types.mode = mode;
        engine.store.set_setting(manner::TYPES, &self.types)
    }

    pub fn copying(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        let store = &engine.store;
        title(ui, &t!("app.copying"));
        let existing = Existing::ALL.map(|e| (e, e.label()));
        ui.columns(2, |c| {
            if choice(&mut c[0], &t!("app.existing_download"), &mut self.download, &existing) {
                actions.push(Action::check(store.set_setting(manner::EXISTING_DOWNLOAD, &self.download)));
            }
            if choice(&mut c[1], &t!("app.existing_upload"), &mut self.upload, &existing) {
                actions.push(Action::check(store.set_setting(manner::EXISTING_UPLOAD, &self.upload)));
            }
        });
        hint(ui, &t!("app.existing_hint"));
        let types = TransferType::ALL.map(|m| (m, m.label()));
        let mut changed = choice(ui, &t!("app.transfer_type"), &mut self.types.mode, &types);
        if self.types.mode == TransferType::Auto {
            if field(ui, &t!("app.text_extensions"), &mut self.extensions, false).lost_focus() {
                self.types.extensions = Types::parse(&self.extensions);
                self.extensions = self.types.extensions.join(" ");
                changed = true;
            }
            changed |= switch(ui, &mut self.types.without_extension, &t!("app.text_plain")).changed();
            changed |= switch(ui, &mut self.types.dotfiles, &t!("app.text_dotfiles")).changed();
        }
        hint(ui, &t!("app.transfer_type_hint"));
        if changed {
            actions.push(Action::check(store.set_setting(manner::TYPES, &self.types)));
        }
    }

    pub fn connections(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("app.network"));
        let modes = [(false, FtpMode::Passive.label()), (true, FtpMode::Active.label())];
        if choice(ui, &t!("app.ftp_mode"), &mut self.ftp_active, &modes) {
            let done = engine.store.set_setting(connection::FTP_ACTIVE, &self.ftp_active);
            engine.hub.disconnect();
            actions.push(Action::check(done));
        }
        hint(ui, &t!("app.ftp_mode_hint"));
        let mut changed = false;
        ui.columns(2, |c| {
            let names = [t!("proxy.reach_address"), t!("proxy.reach_ports")];
            for ((ui, name), text) in c.iter_mut().zip(names).zip(&mut self.reach) {
                changed |= field(ui, &name, text, false).lost_focus();
            }
        });
        hint(ui, &t!("proxy.reach_hint"));
        if changed {
            let done = Reach::parse(&self.reach[0], &self.reach[1])
                .and_then(|reach| engine.store.set_setting(connection::FTP_REACH, &reach));
            if done.is_ok() {
                engine.hub.disconnect();
            }
            actions.push(Action::check(done));
        }

        ui.add_space(6.0);
        let kinds = ProxyKind::ALL.map(|k| (k, k.label()));
        let before = self.kind;
        if choice(ui, &t!("app.proxy"), &mut self.kind, &kinds)
            && (self.proxy.port.is_empty() || self.proxy.port == before.default_port().to_string())
        {
            self.proxy.port = self.kind.default_port().to_string();
        }
        if self.kind != ProxyKind::None {
            // SOCKS 4 knows only a user name.
            self.proxy.show(ui, self.kind != ProxyKind::Socks4);
        }
        hint(ui, &t!("app.proxy_hint"));

        ui.add_space(6.0);
        let kinds = FtpProxyKind::ALL.map(|k| (k, k.label()));
        choice(ui, &t!("app.ftp_proxy"), &mut self.ftp_kind, &kinds);
        if self.ftp_kind != FtpProxyKind::None {
            self.ftp_proxy.show(ui, true);
        }
        if self.ftp_kind == FtpProxyKind::Custom {
            let name = caption(ui, &t!("app.ftp_proxy_commands"));
            let area = TextEdit::multiline(&mut self.commands).desired_rows(4).desired_width(f32::INFINITY);
            ui.add(area).labelled_by(name.id);
            hint(ui, &t!("app.ftp_proxy_commands_hint"));
        }
        hint(ui, &t!("app.ftp_proxy_hint"));
        if button(ui, &t!("app.save_proxy"), Kind::Secondary).clicked() {
            match self.save(engine) {
                Ok(()) => actions.push(Action::Toast(t!("app.proxy_saved"), crate::widgets::Tone::Ok)),
                Err(e) => actions.push(Action::check(Err::<(), Error>(e))),
            }
        }
    }

    fn save(&mut self, engine: &Engine) -> Result<()> {
        let proxy = if self.kind == ProxyKind::None {
            Proxy::default()
        } else {
            Proxy {
                kind: self.kind,
                host: self.proxy.host.trim().into(),
                port: self.proxy.port()?,
                user: self.proxy.user.clone(),
            }
        };
        let ftp = if self.ftp_kind == FtpProxyKind::None {
            FtpProxy::default()
        } else {
            FtpProxy {
                kind: self.ftp_kind,
                host: self.ftp_proxy.host.trim().into(),
                port: self.ftp_proxy.port()?,
                user: self.ftp_proxy.user.clone(),
                commands: self.commands.clone(),
            }
        };
        proxy.validate()?;
        ftp.validate()?;
        self.proxy.save(engine, Proxy::SECRET, !proxy.user.is_empty() && proxy.kind != ProxyKind::Socks4)?;
        self.ftp_proxy.save(engine, FtpProxy::SECRET, !ftp.user.is_empty())?;
        engine.store.set_setting(connection::PROXY, &proxy)?;
        engine.store.set_setting(connection::FTP_PROXY, &ftp)?;
        // Opened connections still use the previous way.
        engine.hub.disconnect();
        Ok(())
    }
}
