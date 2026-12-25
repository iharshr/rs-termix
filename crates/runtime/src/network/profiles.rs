//! Saving and reviewing profiles: imported files, certificates, default names, and what the
//! user has to see again after a sync changed a profile.
use super::{Password, address, description, vpn, vpn::import};
use crate::network::{ConnectRefusal, Manager, VpnError};
use anyhow::{Result, anyhow, bail, ensure};
use rs_termix_core::{
    MaterialChange, NetworkKind, NetworkProfile, NetworkSpec, Store, VpnOptions,
    openvpn::{OpenVpnSpec, Remote, Routing},
    vpn_material::{Bundle, Material},
};
use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroizing;

/// An `.ovpn` file with the files it refers to.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Import {
    pub file: ProfileFile,
    #[serde(default)]
    pub files: Vec<DataFile>,
    /// "Save without these settings"
    #[serde(default)]
    pub skip_unknown: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileFile {
    pub name: String,
    pub text: Zeroizing<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataFile {
    pub name: String,
    /// Base64 in JSON.
    #[serde(deserialize_with = "base64")]
    pub data: Zeroizing<Vec<u8>>,
}
/// The client certificate of an OpenConnect profile.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Certificates {
    pub files: Vec<DataFile>,
}
fn base64<'de, D: Deserializer<'de>>(input: D) -> Result<Zeroizing<Vec<u8>>, D::Error> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let text = Zeroizing::<String>::deserialize(input)?;
    let data = STANDARD.decode(text.as_bytes()).map(Zeroizing::new);
    data.map_err(|_| serde::de::Error::custom("Invalid file"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveVpn {
    pub id: Option<String>,
    pub revision: Option<String>,
    pub spec: NetworkSpec,
    pub import: Option<Import>,
    pub certificate: Option<Certificates>,
    #[serde(default)]
    pub remove_certificate: bool,
    pub password: Option<Password>,
    pub passphrase: Option<Password>,
    #[serde(default)]
    pub remember: bool,
    #[serde(default)]
    pub connect: bool,
    #[serde(default)]
    pub replace: bool,
}

/// What a file contains. Never a password or key, only whether there is one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub has_password: bool,
    pub(crate) review: import::Review,
    /// With the routing that the form starts with.
    pub openvpn: OpenVpnSpec,
}

impl Import {
    fn read(self) -> Result<(import::ImportFile, import::Imported)> {
        let files = self.files.into_iter().map(|file| import::Attachment {
            name: file.name,
            data: file.data,
        });
        let file = import::ImportFile {
            name: self.file.name,
            text: self.file.text,
            files: files.collect(),
            skip_unknown: self.skip_unknown,
        };
        let imported = import::import(&file)?;
        Ok((file, imported))
    }
    /// For the review. Nothing is stored.
    pub(crate) fn preview(self) -> Result<Imported> {
        let (_, mut imported) = self.read()?;
        // NetworkManager cannot leave the routing to the server: it behaves as `all`, so
        // that is what the choice starts with and what gets saved (contract 4.4).
        if cfg!(target_os = "linux") && imported.spec.routing == Routing::Server {
            imported.spec.routing = Routing::All;
            for line in &mut imported.review.routing {
                if line == "Let the server decide" {
                    *line = "Send all traffic through this VPN".into();
                }
            }
        }
        Ok(Imported {
            name: imported.name,
            username: imported.username,
            has_password: imported.password.is_some(),
            review: imported.review,
            openvpn: imported.spec,
        })
    }
    fn complete(self) -> Result<import::Imported> {
        let (file, imported) = self.read()?;
        ensure!(
            import::can_save(&file, &imported.review),
            "This file cannot be saved yet. Check what is missing or not supported in its review."
        );
        Ok(imported)
    }
}

/// A refused request to connect, after which the profile may be stored anyway.
#[derive(Debug)]
pub(crate) struct Refusal {
    pub reason: ConnectRefusal,
    /// The profile that was saved before.
    pub saved: Option<String>,
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.saved.is_some() {
            f.write_str("The VPN was saved, but not connected. ")?;
        }
        self.reason.fmt(f)
    }
}
impl std::error::Error for Refusal {}
impl From<ConnectRefusal> for Refusal {
    fn from(reason: ConnectRefusal) -> Self {
        Self {
            reason,
            saved: None,
        }
    }
}

/// Text for the user: the destination, a warning, and what changed since the last approval
/// on this device.
pub(super) fn review(spec: &NetworkSpec, options: Option<&VpnOptions>) -> String {
    let warning = match spec.kind {
        NetworkKind::Openconnect | NetworkKind::Openvpn => {
            "This connection can change system routes and DNS on the runtime computer."
        }
        NetworkKind::Remote => "Server GatewayPorts can expose this listener beyond loopback.",
        NetworkKind::Local | NetworkKind::Dynamic => {
            "Other users on this device may reach this listener."
        }
    };
    let mut text = format!("{}\n{warning}", description(spec));
    if let Some(note) = vpn::review_note().filter(|_| spec.kind.is_vpn()) {
        text.push_str(&format!("\n{note}"));
    }
    let before = options.filter(|o| o.approved != spec.approval());
    let before = before.and_then(|o| serde_json::from_str(&o.approved_spec).ok());
    if let Some(before) = before {
        let changes = changes(&before, spec).join(", ");
        text.push_str(&format!("\nChanged since you last approved it: {changes}."));
    }
    text
}

fn changes(old: &NetworkSpec, new: &NetworkSpec) -> Vec<&'static str> {
    const CHECK: &[&str] = &["remote-cert-tls", "verify-x509-name"];
    const ROUTING: &[&str] = &["redirect-gateway", "route-nopull"];
    const DNS: &[&str] = &["block-outside-dns"];
    const ENCRYPTION: &[&str] = &[
        "cipher",
        "data-ciphers",
        "data-ciphers-fallback",
        "auth",
        "tls-version-min",
        "tls-version-max",
        "tls-cipher",
        "tls-ciphersuites",
        "tls-groups",
        "key-direction",
    ];
    if old.kind != new.kind {
        return vec!["type of connection"];
    }
    let mut out = vec![];
    let mut note = |changed: bool, text| {
        if changed {
            out.push(text);
        }
    };
    if !new.kind.is_vpn() {
        note(old.host != new.host, "SSH host");
        note(old.listen_port != new.listen_port, "listen port");
        let target = |s: &NetworkSpec| (s.target.clone(), s.target_port);
        note(target(old) != target(new), "target");
        return out;
    }
    note(
        old.gateway != new.gateway || old.protocol != new.protocol,
        "server",
    );
    let mut sign_in =
        old.username != new.username || old.group != new.group || old.needs != new.needs;
    if let (Some(old), Some(new)) = (&old.openvpn, &new.openvpn) {
        let differs = |names: &[&str]| {
            names
                .iter()
                .any(|name| old.options.get(*name) != new.options.get(*name))
        };
        note(old.remotes != new.remotes, "server");
        note(
            old.unchecked != new.unchecked || differs(CHECK),
            "server check",
        );
        note(differs(ENCRYPTION), "encryption");
        note(
            old.routing != new.routing || old.routes != new.routes || differs(ROUTING),
            "routing",
        );
        note(
            old.dns != new.dns || old.domains != new.domains || differs(DNS),
            "DNS",
        );
        sign_in |= old.password != new.password
            || old.challenge != new.challenge
            || old.needs != new.needs;
        let named = [CHECK, ROUTING, DNS, ENCRYPTION].concat();
        let other = old.options.keys().chain(new.options.keys());
        let mut other = other.filter(|name| !named.contains(&name.as_str()));
        note(
            other.any(|name| old.options.get(name) != new.options.get(name)),
            "connection settings",
        );
    }
    note(sign_in, "sign-in");
    note(old.os != new.os, "reported system");
    out
}

/// Refuse a profile that nobody has seen on this device, unless `accepted` is the review of
/// exactly this version.
pub(super) async fn approve(
    store: &Store,
    profile: &NetworkProfile,
    accepted: Option<&str>,
) -> Result<(), ConnectRefusal> {
    let changed = |_| ConnectRefusal::Changed;
    let options = store.vpn_options().await.map_err(changed)?;
    let options = options.get(&profile.id);
    if options.is_some_and(|o| o.approved == profile.spec.approval()) {
        return Ok(());
    }
    let review = review(&profile.spec, options);
    if accepted != Some(&review) {
        return Err(ConnectRefusal::ReviewNeeded { review });
    }
    let approved = store.approve_network(&profile.id, &profile.spec).await;
    approved.map_err(changed)
}

/// The kinds that a profile needs and this device lacks.
pub(super) fn missing(spec: &NetworkSpec, stored: Option<&Vec<String>>) -> Vec<String> {
    let needs = spec.openvpn.as_ref().map_or(&spec.needs, |o| &o.needs);
    needs
        .iter()
        .filter(|kind| !stored.is_some_and(|stored| stored.contains(kind)))
        .cloned()
        .collect()
}

/// One PEM file with both parts, two PEM files, or one PKCS#12 file.
fn certificate(files: &[DataFile]) -> Result<Bundle> {
    const PAIR: &str = "Add the certificate together with its private key.";
    let mut bundle = Bundle::new();
    let (mut certificates, mut keys) =
        (Zeroizing::new(String::new()), Zeroizing::new(String::new()));
    for file in files {
        if is_pkcs12(&file.data) {
            ensure!(
                !bundle.contains(Material::Pkcs12),
                "Add only one PKCS#12 file."
            );
            bundle.insert(Material::Pkcs12, &file.data)?;
            continue;
        }
        let text = std::str::from_utf8(&file.data)
            .map_err(|_| anyhow!("Add a PEM file or a PKCS#12 file."))?;
        // Each block goes to its kind. Without this, a file with both would be refused.
        let mut part: Option<&mut Zeroizing<String>> = None;
        for line in text.lines() {
            let label = line.trim().strip_prefix("-----BEGIN ");
            if let Some(label) = label.and_then(|l| l.strip_suffix("-----")) {
                part = Some(
                    if label.ends_with("PRIVATE KEY") || label == "EC PARAMETERS" {
                        &mut keys
                    } else {
                        &mut certificates
                    },
                );
            }
            if let Some(text) = &mut part {
                text.push_str(line);
                text.push('\n');
            }
            if line.trim().starts_with("-----END ") {
                part = None;
            }
        }
    }
    if bundle.contains(Material::Pkcs12) {
        ensure!(certificates.is_empty() && keys.is_empty(), PAIR);
        return Ok(bundle);
    }
    ensure!(!certificates.is_empty() && !keys.is_empty(), PAIR);
    bundle.insert(Material::Cert, certificates.as_bytes())?;
    bundle.insert(Material::Key, keys.as_bytes())?;
    Ok(bundle)
}
/// A DER sequence that starts with version 3. A certificate starts with another sequence.
fn is_pkcs12(data: &[u8]) -> bool {
    let header = match data {
        [0x30, 0x81, ..] => 3,
        [0x30, 0x82, ..] => 4,
        [0x30, 0x83, ..] => 5,
        [0x30, ..] => 2,
        _ => return false,
    };
    data.get(header..)
        .is_some_and(|d| d.starts_with(&[2, 1, 3]))
}

fn sealed(id: &str, bundle: &Bundle) -> Result<MaterialChange> {
    Ok(MaterialChange::Replace {
        kinds: bundle.kinds(),
        ciphertext: vpn::seal(id, bundle)?,
    })
}

impl Manager {
    /// Everything of one form. Returns the ID of the stored profile.
    pub(super) async fn save_vpn(
        &self,
        store: &Store,
        save: SaveVpn,
    ) -> Result<String, anyhow::Error> {
        // Before the first wait: the user can forget the sign-in while this goes on.
        let permit = save.id.as_ref().map(|id| self.supervisor.permit(id));
        let mut spec = save.spec;
        ensure!(spec.kind.is_vpn(), "Not a VPN profile");
        ensure!(
            save.id.is_some() == save.revision.is_some(),
            "Missing profile revision"
        );
        let typed = |value: Option<Password>| value.filter(|value| !value.0.is_empty());
        let (mut password, passphrase) = (typed(save.password), typed(save.passphrase));
        if save.connect || save.remember || password.is_some() || passphrase.is_some() {
            self.require_vpn()?;
        }
        let list = store.list_network_profiles().await?.profiles;
        let previous = match (&save.id, &save.revision) {
            (Some(id), Some(revision)) => {
                self.vpn_idle(id)?;
                let found = list.iter().find(|p| p.id == *id && p.revision == *revision);
                Some(
                    found
                        .ok_or(ConnectRefusal::Changed)
                        .map_err(Refusal::from)?,
                )
            }
            _ => None,
        };
        // A form that was not given files says nothing about them.
        let same_kind = previous.filter(|p| p.spec.kind == spec.kind);
        let mut material = None;
        match (save.import, spec.kind) {
            (Some(file), NetworkKind::Openvpn) => {
                let mut imported = file.complete()?;
                let choice = spec.openvpn.take();
                imported.require_server_certificate(!choice.as_ref().is_some_and(|c| c.unchecked));
                if let Some(choice) = choice {
                    imported.spec.routing = choice.routing;
                }
                if spec.name.trim().is_empty() {
                    spec.name = imported.name;
                }
                password = password.or(imported.password);
                spec.openvpn = Some(imported.spec);
                material = Some(imported.material);
            }
            (Some(_), _) => bail!("Only an OpenVPN profile can be imported from a file."),
            (None, NetworkKind::Openvpn) => {
                let old = same_kind.and_then(|p| p.spec.openvpn.as_ref());
                let new = spec.openvpn.as_mut();
                let (Some(old), Some(new)) = (old, new) else {
                    bail!("Choose the .ovpn file of this VPN.");
                };
                new.needs.clone_from(&old.needs);
            }
            (None, _) => {
                spec.needs = same_kind.map_or(vec![], |p| p.spec.needs.clone());
            }
        }
        if save.remove_certificate || save.certificate.is_some() {
            ensure!(
                spec.kind == NetworkKind::Openconnect,
                "The certificates of an OpenVPN profile come with its file."
            );
            spec.needs = vec![];
        }
        if let Some(files) = save.certificate {
            let bundle = certificate(&files.files)?;
            spec.needs = bundle.kinds();
            material = Some(bundle);
        }
        let others = list.iter().filter(|p| Some(&p.id) != save.id.as_ref());
        let names: Vec<_> = others.map(|p| p.spec.name.as_str()).collect();
        vpn::default_name(&mut spec, &names);
        spec.validate()?;
        for value in password.iter().chain(&passphrase) {
            value.validate()?;
        }
        if let Some(passphrase) = &passphrase {
            let stored = match (&material, same_kind) {
                (None, Some(p)) => vpn::open(store, &p.id).await?,
                _ => None,
            };
            let wrong = match material.as_ref().or(stored.as_ref()) {
                Some(bundle) => vpn::check_passphrase(bundle, passphrase).await == Some(false),
                None => false,
            };
            // Before anything is stored.
            ensure!(!wrong, VpnError::PassphraseWrong);
        }
        let remove = save.remove_certificate && material.is_none();
        let previous = previous.map(|p| (&*p.id, &*p.revision));
        let profile = store
            .save_vpn(previous, spec, move |id| match &material {
                Some(bundle) => sealed(id, bundle),
                None if remove => Ok(MaterialChange::Remove),
                None => Ok(MaterialChange::Keep),
            })
            .await?;
        // An older sign-in in memory may be for another server or another key.
        self.supervisor.forget(&profile.id);
        let id = profile.id.clone();
        if save.connect {
            let connect = super::Connect {
                id: id.clone(),
                revision: profile.revision,
                password,
                passphrase,
                remember: save.remember,
                replace: save.replace,
                review: None,
            };
            let refused = |reason| Refusal {
                reason,
                saved: Some(id.clone()),
            };
            self.vpn_start(store, connect, false, permit)
                .await
                .map_err(refused)?;
        } else if save.remember {
            let not_saved = |_| {
                anyhow!("The VPN was saved. Could not save the password in the system keyring.")
            };
            let permit = permit.unwrap_or_else(|| self.supervisor.permit(&id));
            if let Some(password) = &password {
                let saved =
                    vpn::remember(store, &self.db, &profile, Some(password), &[], &permit).await;
                saved.map_err(not_saved)?;
                store.set_vpn_rejected(&id, false).await?;
            }
            if let Some(passphrase) = &passphrase {
                let saved =
                    vpn::remember_passphrase(store, &self.db, &id, passphrase, &permit).await;
                saved.map_err(not_saved)?;
            }
        }
        Ok(id)
    }

    /// Fill what a synced profile needs from the same file that it came from.
    pub(super) async fn add_vpn_file(
        &self,
        store: &Store,
        id: &str,
        revision: &str,
        file: Import,
        review: Option<&str>,
    ) -> Result<()> {
        self.vpn_idle(id)?;
        let changed = |_| Refusal::from(ConnectRefusal::Changed);
        let profile = vpn::current(store, id, revision).await.map_err(changed)?;
        let Some(openvpn) = &profile.spec.openvpn else {
            bail!("Add the certificate in Edit.");
        };
        let imported = file.read()?.1;
        let known = |server: &Remote| {
            openvpn.remotes.iter().any(|r| {
                r.host.eq_ignore_ascii_case(&server.host)
                    && (r.port, r.proto) == (server.port, server.proto)
            })
        };
        let servers = &imported.spec.remotes;
        if let Some(other) = servers.iter().find(|server| !known(server)) {
            bail!(
                "This file is for another VPN: {}:{} is not a server of this profile.",
                address(&other.host),
                other.port
            );
        }
        ensure!(!servers.is_empty(), "The file names no server.");
        // Storing material also stores that the user approved the profile.
        approve(store, &profile, review)
            .await
            .map_err(Refusal::from)?;
        // What cannot be opened any more is replaced as a whole.
        let stored = vpn::open(store, id).await.unwrap_or_default();
        let mut bundle = stored.unwrap_or_default();
        for name in &openvpn.needs {
            let kind = Material::from_name(name).ok_or(VpnError::Internal)?;
            if bundle.contains(kind) {
                continue;
            }
            let data = imported.material.get(kind).ok_or_else(|| {
                anyhow!("This file does not contain everything that this VPN needs: {name}.")
            })?;
            bundle.insert(kind, data)?;
        }
        let previous = Some((id, revision));
        store
            .save_vpn(previous, profile.spec.clone(), |id| sealed(id, &bundle))
            .await?;
        self.supervisor.forget(id);
        Ok(())
    }
}
