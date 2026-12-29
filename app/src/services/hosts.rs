//! Resolves saved machine identities and credentials on the storage worker.

use std::fmt::Write as _;

use ruserbox_ssh::{ConnectionRoute, Credential, HostIdentity, Login};
use ruserbox_storage::{
    ClientStore, Credential as StoredCredential, CredentialKind, HostJump, HostProfile, PrivateKey,
    SshLoginProfile, SshSettings, StoredSshCredential,
};
use zeroize::Zeroizing;

#[path = "hosts_edit.rs"]
pub(crate) mod edit;

const PAGE_SIZE: usize = 16;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub host: HostIdentity,
    pub user: String,
}

impl Endpoint {
    pub fn new(id: &str, address: &str, port: u16, user: &str) -> Result<Self, &'static str> {
        let host =
            HostIdentity::new(id, address.trim(), port).map_err(|_| "Invalid SSH endpoint")?;
        let user = user.trim();
        if user.is_empty() || user.len() > 512 || user.chars().any(char::is_control) {
            return Err("Enter a valid SSH username");
        }
        Ok(Self {
            host,
            user: user.to_owned(),
        })
    }

    pub fn login(self, password: Zeroizing<String>) -> Login {
        self.authenticated(Credential::Password(password))
    }

    fn authenticated(self, credential: Credential) -> Login {
        Login {
            host: self.host,
            user: self.user,
            credential,
        }
    }

    pub fn label(&self) -> String {
        format!("{}@{}", self.user, address_label(&self.host))
    }
}

pub(crate) fn address_label(host: &HostIdentity) -> String {
    let address = host.address();
    if address.contains(':') {
        format!("[{address}]:{}", host.port())
    } else {
        format!("{address}:{}", host.port())
    }
}

#[derive(Clone)]
pub(crate) struct SavedHost {
    pub id: String,
    pub name: String,
    pub ssh: Option<SavedSsh>,
    pub tags: Vec<String>,
    /// Stable IDs of the saved jump route, in connection order.
    pub jumps: Vec<String>,
    revision: i64,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SavedSsh {
    pub endpoint: Endpoint,
    pub authentication: SavedAuth,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedAuth {
    Password { remembered: bool },
    PrivateKey,
}

pub(crate) struct ResolvedLogin {
    pub login: Login,
    pub route: ConnectionRoute,
}

#[derive(Default)]
pub(crate) struct HostPage {
    pub hosts: Vec<SavedHost>,
    pub after: Option<String>,
    pub next: Option<String>,
}

pub(crate) struct NewHost {
    pub endpoint: Endpoint,
    pub name: String,
    pub tags: Vec<String>,
    pub password: Option<Zeroizing<String>>,
    pub jumps: Vec<String>,
}

impl SavedHost {
    pub(crate) fn from_profile(profile: HostProfile) -> Self {
        let ssh = ssh_profile(&profile);
        Self {
            id: profile.id,
            name: profile.name,
            ssh,
            tags: profile.tags,
            jumps: Vec::new(),
            revision: profile.rev,
        }
    }

    /// Include the stored jump route, for display and editing.
    pub(crate) fn with_route(profile: HostProfile, store: &ClientStore) -> Result<Self, String> {
        let jumps = store
            .host_jumps(&profile.id)
            .map_err(storage_error)?
            .into_iter()
            .map(|jump| jump.target_id)
            .collect();
        Ok(Self {
            jumps,
            ..Self::from_profile(profile)
        })
    }
}

fn ssh_profile(profile: &HostProfile) -> Option<SavedSsh> {
    let ssh = &profile.ssh;
    if !ssh.enabled
        || profile.is_local
        || profile
            .system_type
            .as_ref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("windows"))
        || (ssh.private_key_id.is_some() && ssh.password_id.is_some())
        || ssh.key_path.is_some()
        || ssh.alternate_url.is_some()
        || ssh.proxy_command.is_some()
        || ssh.identity_agent.is_some()
        || ssh.control_path.is_some()
        || ssh.allow_legacy_algorithms
        || ssh.forward_agent
    {
        return None;
    }
    let endpoint = Endpoint::new(
        &profile.id,
        ssh.address.as_deref()?,
        ssh.port.unwrap_or(22),
        ssh.user.as_deref()?,
    )
    .ok()?;
    Some(SavedSsh {
        endpoint,
        authentication: if ssh.private_key_id.is_some() {
            SavedAuth::PrivateKey
        } else {
            SavedAuth::Password {
                remembered: ssh.password_id.is_some(),
            }
        },
    })
}

pub(crate) fn page(store: &ClientStore, after: Option<String>) -> Result<HostPage, String> {
    let mut profiles = store
        .list_host_profiles(after.as_deref(), PAGE_SIZE + 1)
        .map_err(storage_error)?;
    let next = if profiles.len() > PAGE_SIZE {
        profiles.truncate(PAGE_SIZE);
        Some(profiles[PAGE_SIZE - 1].id.clone())
    } else {
        None
    };
    Ok(HostPage {
        hosts: profiles
            .into_iter()
            .map(|profile| SavedHost::with_route(profile, store))
            .collect::<Result<_, _>>()?,
        after,
        next,
    })
}

pub(crate) fn save(store: &ClientStore, new: NewHost) -> Result<SavedHost, String> {
    save_with_key(store, new, None)
}

pub(crate) fn save_with_key(
    store: &ClientStore,
    new: NewHost,
    key: Option<Zeroizing<String>>,
) -> Result<SavedHost, String> {
    let updated_at = super::timestamp_millis()?;
    let name = new.name.trim();
    if name.len() > 512 || name.chars().any(char::is_control) {
        return Err("Enter a valid machine name".into());
    }
    let Endpoint { host, user } = new.endpoint;
    let id = random_id("host")?;
    let private_key = key.map(|key| {
        Credential::validate_saved_key(&key)
            .map_err(|_| "Choose an OpenSSH Ed25519, RSA or ECDSA key within the supported unlock limits")?;
        Ok::<_, String>(PrivateKey {
            id: random_id("key")?,
            name: format!("{} ({id})", if name.is_empty() { host.address() } else { name }),
            key,
            comment: None,
            updated_at,
            rev: 1,
        })
    }).transpose()?;
    let credential = new
        .password
        .map(|secret| {
            Ok::<_, String>(StoredCredential {
                id: random_id("password")?,
                kind: CredentialKind::SshPassword,
                secret,
                updated_at,
                rev: 1,
            })
        })
        .transpose()?;
    let host = HostProfile {
        id,
        name: if name.is_empty() {
            host.address()
        } else {
            name
        }
        .to_owned(),
        system_type: None,
        auto_connect: false,
        is_local: false,
        preferred_transport: Some("ssh".into()),
        ssh: SshSettings {
            address: Some(host.address().to_owned()),
            port: Some(host.port()),
            user: Some(user),
            password_id: credential.as_ref().map(|record| record.id.clone()),
            private_key_id: private_key.as_ref().map(|record| record.id.clone()),
            enabled: true,
            ..Default::default()
        },
        monitor: Default::default(),
        tags: new.tags,
        updated_at,
        rev: 1,
    };
    let jumps = new
        .jumps
        .into_iter()
        .enumerate()
        .map(|(index, target_id)| HostJump {
            ordinal: index as i64,
            target_id,
        })
        .collect::<Vec<_>>();
    store
        .create_host_profile_with_route(&host, credential.as_ref(), private_key.as_ref(), &jumps)
        .map_err(storage_error)?;
    SavedHost::with_route(host, store)
}

pub(crate) fn login(
    store: &ClientStore,
    selected: SavedHost,
    entered: Option<Zeroizing<String>>,
) -> Result<(String, ResolvedLogin), String> {
    let profiles = store
        .ssh_route_profile(&selected.id, selected.revision, entered.is_none())
        .map_err(|error| match error {
            ruserbox_storage::Error::HostMissing => "The saved machine was removed".into(),
            ruserbox_storage::Error::HostRevisionChanged => {
                "The machine changed. Select it again before connecting".into()
            }
            ruserbox_storage::Error::CredentialReference => {
                "A saved SSH credential is missing or incompatible".into()
            }
            error => storage_error(error),
        })?;
    let ssh = ssh_profile(&profiles.target.host)
        .ok_or("This machine requires a different connection policy")?;
    if selected.ssh.as_ref() != Some(&ssh) {
        return Err("The machine changed. Select it again before connecting".into());
    }
    let mut route = ConnectionRoute::default();
    for hop in profiles.jumps {
        let ssh = ssh_profile(&hop.host)
            .ok_or("A jump host requires an unsupported connection policy")?;
        let login = credential_login(ssh, hop.credential, None)
            .map_err(|error| format!("Jump host {}: {error}", hop.host.name))?;
        route.jumps.push(login);
    }
    let SshLoginProfile { host, credential } = profiles.target;
    let login = credential_login(ssh, credential, entered)?;
    Ok((host.name, ResolvedLogin { login, route }))
}

fn credential_login(
    ssh: SavedSsh,
    stored: Option<StoredSshCredential>,
    entered: Option<Zeroizing<String>>,
) -> Result<Login, &'static str> {
    match (ssh.authentication, stored) {
        (SavedAuth::PrivateKey, Some(StoredSshCredential::Key(key))) => {
            let credential =
                Credential::load_saved_key(&key.key, entered.as_deref().map(String::as_str))
                    .map_err(|_| "Could not unlock the selected SSH key")?;
            Ok(ssh.endpoint.authenticated(credential))
        }
        (SavedAuth::Password { .. }, password) => {
            let password = entered
                .or_else(|| match password {
                    Some(StoredSshCredential::Password(password)) => Some(password.secret),
                    _ => None,
                })
                .ok_or("Enter the SSH password or save a password for this jump host")?;
            Ok(ssh.endpoint.login(password))
        }
        _ => Err("The selected SSH private key is missing"),
    }
}

pub(crate) fn forget_password(
    store: &ClientStore,
    selected: SavedHost,
) -> Result<SavedHost, String> {
    store
        .forget_ssh_password(&selected.id, selected.revision, super::timestamp_millis()?)
        .map(SavedHost::from_profile)
        .map_err(storage_error)
}

pub(crate) fn random_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not generate a stable ID")?;
    let mut id = String::with_capacity(prefix.len() + 1 + bytes.len() * 2);
    id.push_str(prefix);
    id.push('-');
    for byte in bytes {
        write!(id, "{byte:02x}").expect("writing to String is infallible");
    }
    Ok(id)
}

fn storage_error(error: ruserbox_storage::Error) -> String {
    format!("Client storage: {error}")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::collections::BTreeSet;

    use ruserbox_storage::HostJump;

    use super::*;
    use crate::services::openssh_tests::TestDevice;

    fn draft(name: &str, password: Option<&str>) -> NewHost {
        NewHost {
            endpoint: Endpoint::new("quick-connect", "Example.ORG", 2222, "  admin ").unwrap(),
            name: name.into(),
            tags: Vec::new(),
            password: password.map(|p| Zeroizing::new(p.into())),
            jumps: Vec::new(),
        }
    }

    #[test]
    fn saved_profiles_keep_stable_ids_and_only_retain_opted_in_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("client.redb");
        let device = TestDevice::default();
        let secret = "stored fixture credential that must not appear in the database";
        let (a, b) = {
            let db = ClientStore::create(&file, &device).unwrap();
            let a = save(&db, draft(" Home lab  ", Some(secret))).unwrap();
            let b = save(&db, draft("", None)).unwrap();
            assert_ne!(a.id, b.id);
            assert_eq!(db.credential_count().unwrap(), 1);
            (a, b)
        };
        assert!(
            !std::fs::read(&file)
                .unwrap()
                .windows(secret.len())
                .any(|window| window == secret.as_bytes())
        );
        let db = ClientStore::open(&file, &device).unwrap();
        let records = page(&db, None).unwrap();
        assert!(records.after.is_none());
        assert!(records.next.is_none());
        let saved = records.hosts.iter().find(|row| row.id == a.id).unwrap();
        assert_eq!(saved.name, "Home lab");
        assert_eq!(
            saved.ssh.as_ref().unwrap().endpoint.label(),
            "admin@example.org:2222"
        );
        let (name, login) = login(&db, saved.clone(), None).unwrap();
        assert_eq!(name, "Home lab");
        assert_eq!(login.login.host.profile_id(), a.id);
        assert_eq!(login.login.user, "admin");
        assert!(login.route.jumps.is_empty());
        assert!(
            matches!(login.login.credential, Credential::Password(value) if value.as_str() == secret)
        );
        let (_, alternate) =
            super::login(&db, saved.clone(), Some(Zeroizing::new("other".into()))).unwrap();
        assert!(
            matches!(alternate.login.credential, Credential::Password(value) if value.as_str() == "other")
        );

        let saved = records
            .hosts
            .into_iter()
            .find(|row| row.id == b.id)
            .unwrap();
        assert_eq!(saved.name, "example.org");
        assert!(matches!(
            saved.ssh.as_ref().unwrap().authentication,
            SavedAuth::Password { remembered: false }
        ));
        assert!(super::login(&db, saved.clone(), None).is_err());
        let (_, one_time) =
            super::login(&db, saved, Some(Zeroizing::new("one time".into()))).unwrap();
        assert_eq!(one_time.login.host.profile_id(), b.id);
        assert!(
            matches!(one_time.login.credential, Credential::Password(value) if value.as_str() == "one time")
        );
        assert_eq!(db.credential_count().unwrap(), 1);
    }

    #[test]
    fn machine_pages_have_a_stable_exclusive_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let db =
            ClientStore::create(&dir.path().join("client.redb"), &TestDevice::default()).unwrap();
        let ids = (0..PAGE_SIZE * 2)
            .map(|index| save(&db, draft(&index.to_string(), None)).unwrap().id)
            .collect::<BTreeSet<_>>();
        let first = page(&db, None).unwrap();
        let second = page(&db, first.next.clone()).unwrap();
        assert_eq!(first.hosts.len(), PAGE_SIZE);
        assert_eq!(second.hosts.len(), PAGE_SIZE);
        assert_eq!(second.after, first.next);
        assert!(second.next.is_none());
        assert_eq!(
            first
                .hosts
                .into_iter()
                .chain(second.hosts)
                .map(|host| host.id)
                .collect::<Vec<_>>(),
            ids.into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn stale_identity_and_missing_jump_credential_block_saved_login_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let db =
            ClientStore::create(&dir.path().join("client.redb"), &TestDevice::default()).unwrap();
        let saved = save(&db, draft("proxy target", Some("fixture password"))).unwrap();
        let jump = save(&db, draft("gateway", None)).unwrap();
        let mut profile = db.host_profile(&saved.id).unwrap().unwrap();
        profile.ssh.port = Some(2223);
        db.put_host_profile(&profile).unwrap();
        assert_eq!(
            login(&db, saved, None).err().unwrap(),
            "The machine changed. Select it again before connecting"
        );
        db.import_host_jumps(
            &profile.id,
            &[HostJump {
                ordinal: 1,
                target_id: jump.id,
            }],
        )
        .unwrap();
        assert!(
            login(&db, SavedHost::from_profile(profile), None)
                .err()
                .unwrap()
                .starts_with("Jump host gateway:")
        );
    }

    #[test]
    fn saved_route_resolves_in_order_and_cannot_skip_a_required_hop() {
        let dir = tempfile::tempdir().unwrap();
        let db =
            ClientStore::create(&dir.path().join("client.redb"), &TestDevice::default()).unwrap();
        let first = save(&db, draft("first gateway", Some("first password"))).unwrap();
        let mut second = draft("second gateway", Some("second password"));
        second.endpoint = Endpoint::new("quick-connect", "middle.example.org", 22, "jump").unwrap();
        second.jumps.push(first.id.clone());
        let second = save(&db, second).unwrap();

        let mut target = draft("target", Some("target password"));
        target.endpoint =
            Endpoint::new("quick-connect", "target.example.org", 22, "operator").unwrap();
        target.jumps.extend([first.id.clone(), second.id.clone()]);
        let target = save(&db, target).unwrap();
        let (_, resolved) = login(&db, target.clone(), None).unwrap();
        assert_eq!(resolved.login.host.profile_id(), target.id);
        assert_eq!(
            resolved
                .route
                .jumps
                .iter()
                .map(|login| login.host.profile_id())
                .collect::<Vec<_>>(),
            [first.id.as_str(), second.id.as_str()]
        );

        db.import_host_jumps(
            &target.id,
            &[HostJump {
                ordinal: 0,
                target_id: second.id,
            }],
        )
        .unwrap();
        assert!(
            login(&db, target, None)
                .err()
                .unwrap()
                .contains("required route")
        );
    }

    #[test]
    fn forgetting_saved_password_keeps_endpoint_pins_and_requires_entry() {
        let dir = tempfile::tempdir().unwrap();
        let db =
            ClientStore::create(&dir.path().join("client.redb"), &TestDevice::default()).unwrap();
        let saved = save(&db, draft("known machine", Some("fixture password"))).unwrap();
        let endpoint = crate::services::endpoint(&saved.ssh.as_ref().unwrap().endpoint.host);
        db.remember_host_key(endpoint, "ssh-ed25519", b"test public key")
            .unwrap();
        let updated = forget_password(&db, saved.clone()).unwrap();
        assert_eq!(updated.id, saved.id);
        assert!(
            matches!(db.host_key(endpoint, "ssh-ed25519").unwrap(), Some(key) if key == b"test public key")
        );
        assert_eq!(db.credential_count().unwrap(), 0);
        assert!(login(&db, saved.clone(), None).is_err());
        assert!(forget_password(&db, saved).is_err());
        assert!(login(&db, updated.clone(), None).is_err());
        let (_, login) = login(&db, updated, Some(Zeroizing::new("typed".into()))).unwrap();
        assert!(
            matches!(login.login.credential, Credential::Password(password) if password.as_str() == "typed")
        );
    }
}
