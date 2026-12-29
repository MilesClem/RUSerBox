//! Reviewed edits, deletion, search, trust replacement and Zellij
//! associations for saved machines. Runs on the storage worker.

use ruserbox_ssh::{Credential, wire_key_fingerprint};
use ruserbox_storage::{
    ClientStore, Credential as StoredCredential, CredentialKind, HostEdit, HostJump, HostProfile,
    KnownHostEndpoint, PinnedHostKey, PrivateKey, ZellijSession,
};
use zeroize::Zeroizing;

use super::{Endpoint, HostPage, PAGE_SIZE, SavedHost, random_id, ssh_profile, storage_error};

pub(crate) const MAX_TAGS: usize = 32;
const MAX_TAG_CHARS: usize = 64;

/// How a reviewed edit changes the machine's SSH authentication.
pub(crate) enum AuthChange {
    Keep,
    /// Ask for a password on each connection; stored credentials are released.
    PromptPassword,
    StorePassword(Zeroizing<String>),
    /// Replace the credential with a newly imported OpenSSH private key.
    ImportKey(Zeroizing<String>),
}

pub(crate) struct HostDraft {
    pub endpoint: Endpoint,
    pub name: String,
    pub tags: Vec<String>,
    pub authentication: AuthChange,
    /// `None` keeps the stored route.
    pub jumps: Option<Vec<String>>,
}

/// Split a comma-separated tag list, trimming and dropping duplicates.
pub(crate) fn parse_tags(text: &str) -> Result<Vec<String>, &'static str> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text
        .split([',', '，'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        if tag.chars().count() > MAX_TAG_CHARS || tag.chars().any(char::is_control) {
            return Err("Tags are limited to 64 printable characters");
        }
        if !tags.iter().any(|known| known == tag) {
            tags.push(tag.to_owned());
        }
    }
    if tags.len() > MAX_TAGS {
        return Err("Use at most 32 tags");
    }
    Ok(tags)
}

/// Replace a saved machine after the user reviewed `selected`.
pub(crate) fn update(
    store: &ClientStore,
    selected: &SavedHost,
    draft: HostDraft,
) -> Result<SavedHost, String> {
    let updated_at = super::super::timestamp_millis()?;
    let current = store
        .host_profile(&selected.id)
        .map_err(storage_error)?
        .ok_or("The saved machine was removed")?;
    if current.rev != selected.revision {
        return Err("The machine changed. Select it again before editing".into());
    }
    if ssh_profile(&current).is_none() {
        return Err("This machine uses a connection policy that cannot be edited here".into());
    }
    let name = draft.name.trim();
    if name.len() > 512 || name.chars().any(char::is_control) {
        return Err("Enter a valid machine name".into());
    }
    let Endpoint { host, user } = draft.endpoint;
    if host.profile_id() != selected.id {
        return Err("The machine identity does not match the selection".into());
    }
    let mut profile: HostProfile = current.clone();
    profile.name = if name.is_empty() {
        host.address()
    } else {
        name
    }
    .to_owned();
    profile.tags = draft.tags;
    profile.ssh.address = Some(host.address().to_owned());
    profile.ssh.port = Some(host.port());
    profile.ssh.user = Some(user);
    let mut password = None;
    let mut key = None;
    match draft.authentication {
        AuthChange::Keep => {}
        AuthChange::PromptPassword => {
            profile.ssh.password_id = None;
            profile.ssh.private_key_id = None;
        }
        AuthChange::StorePassword(secret) => {
            let credential = StoredCredential {
                id: random_id("password")?,
                kind: CredentialKind::SshPassword,
                secret,
                updated_at,
                rev: 1,
            };
            profile.ssh.password_id = Some(credential.id.clone());
            profile.ssh.private_key_id = None;
            password = Some(credential);
        }
        AuthChange::ImportKey(text) => {
            Credential::validate_saved_key(&text).map_err(|_| {
                "Choose an OpenSSH Ed25519, RSA or ECDSA key within the supported unlock limits"
            })?;
            let id = random_id("key")?;
            profile.ssh.private_key_id = Some(id.clone());
            profile.ssh.password_id = None;
            key = Some(PrivateKey {
                name: format!("{} ({id})", profile.name),
                id,
                key: text,
                comment: None,
                updated_at,
                rev: 1,
            });
        }
    }
    let jumps = draft.jumps.map(|ids| {
        ids.into_iter()
            .enumerate()
            .map(|(index, target_id)| HostJump {
                ordinal: index as i64,
                target_id,
            })
            .collect::<Vec<_>>()
    });
    store
        .update_host_profile(HostEdit {
            host: &profile,
            expected_revision: selected.revision,
            updated_at,
            new_password: password.as_ref(),
            new_private_key: key.as_ref(),
            jumps: jumps.as_deref(),
        })
        .map_err(edit_error)
        .and_then(|profile| SavedHost::with_route(profile, store))
}

/// Delete a reviewed machine with its route, forwards, pins and sessions.
pub(crate) fn delete(store: &ClientStore, selected: &SavedHost) -> Result<(), String> {
    store
        .delete_host_profile(&selected.id, selected.revision)
        .map(drop)
        .map_err(edit_error)
}

fn edit_error(error: ruserbox_storage::Error) -> String {
    use ruserbox_storage::Error as E;
    match error {
        E::HostMissing => "The saved machine was removed".into(),
        E::HostRevisionChanged => "The machine changed. Select it again before editing".into(),
        E::HostInUse => "Another machine uses this one as a jump host".into(),
        E::HostJumpReference => "A selected jump host was removed".into(),
        E::HostJumpCycle => "The jump route repeats a machine".into(),
        E::HostJumpLimit => "The jump route is too long".into(),
        E::HostTags => "Tags must be unique".into(),
        error => storage_error(error),
    }
}

/// Case-insensitive match on name, endpoint, user and tags. A `tag:` term
/// requires an exact tag; other terms must each appear somewhere.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct HostFilter {
    terms: Vec<String>,
    tags: Vec<String>,
}

impl HostFilter {
    pub fn parse(text: &str) -> Self {
        let mut filter = Self::default();
        for term in text.split_whitespace().take(16) {
            match term.strip_prefix("tag:") {
                Some(tag) if !tag.is_empty() => filter.tags.push(tag.to_lowercase()),
                _ => filter.terms.push(term.to_lowercase()),
            }
        }
        filter
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.tags.is_empty()
    }

    pub fn matches(&self, profile: &HostProfile) -> bool {
        let tags: Vec<String> = profile.tags.iter().map(|tag| tag.to_lowercase()).collect();
        if !self.tags.iter().all(|wanted| tags.contains(wanted)) {
            return false;
        }
        let haystack = [
            Some(profile.name.as_str()),
            profile.ssh.address.as_deref(),
            profile.ssh.user.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::to_lowercase)
        .chain(tags)
        .collect::<Vec<_>>()
        .join("\n");
        self.terms
            .iter()
            .all(|term| haystack.contains(term.as_str()))
    }
}

/// A filtered page. Pages can be shorter than the page size when the scan
/// budget ends first; `next` then continues from the last scanned row.
pub(crate) fn search(
    store: &ClientStore,
    after: Option<String>,
    filter: &HostFilter,
) -> Result<HostPage, String> {
    if filter.is_empty() {
        return super::page(store, after);
    }
    let (mut profiles, cursor) = store
        .find_host_profiles(after.as_deref(), PAGE_SIZE + 1, |profile| {
            filter.matches(profile)
        })
        .map_err(storage_error)?;
    let next = if profiles.len() > PAGE_SIZE {
        profiles.truncate(PAGE_SIZE);
        Some(profiles[PAGE_SIZE - 1].id.clone())
    } else {
        cursor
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

/// The pins the user reviews before replacing trust for a saved machine.
pub(crate) struct TrustReview {
    pub host: SavedHost,
    pins: Vec<PinnedHostKey>,
    /// Algorithm and SHA256 fingerprint of each stored pin, in storage order.
    pub fingerprints: Vec<(String, String)>,
}

fn pin_endpoint(host: &SavedHost) -> Result<KnownHostEndpoint<'_>, String> {
    let ssh = host
        .ssh
        .as_ref()
        .ok_or("This machine has no editable SSH endpoint")?;
    Ok(KnownHostEndpoint {
        profile_id: &host.id,
        address: ssh.endpoint.host.address(),
        port: ssh.endpoint.host.port(),
    })
}

pub(crate) fn trust_review(store: &ClientStore, host: SavedHost) -> Result<TrustReview, String> {
    let pins = store
        .pinned_host_keys(pin_endpoint(&host)?)
        .map_err(storage_error)?;
    let fingerprints = pins
        .iter()
        .map(|pin| {
            let fingerprint = wire_key_fingerprint(&pin.wire_key)
                .unwrap_or_else(|_| "unreadable stored key".into());
            (pin.algorithm.clone(), fingerprint)
        })
        .collect();
    Ok(TrustReview {
        host,
        pins,
        fingerprints,
    })
}

/// Forget exactly the reviewed pins. The next connection shows the
/// presented key's fingerprint for an explicit first-use confirmation.
pub(crate) fn replace_trust(store: &ClientStore, review: TrustReview) -> Result<usize, String> {
    store
        .forget_host_keys(pin_endpoint(&review.host)?, &review.pins)
        .map_err(|error| match error {
            ruserbox_storage::Error::HostKeysChanged => {
                "The stored host keys changed. Review them again".into()
            }
            error => storage_error(error),
        })
}

pub(crate) fn remember_session(
    store: &ClientStore,
    host_id: &str,
    session: &str,
    working_directory: Option<&str>,
) -> Result<(), String> {
    let now = super::super::timestamp_millis()?;
    store
        .remember_zellij_session(&ZellijSession {
            host_id: host_id.to_owned(),
            session: session.to_owned(),
            working_directory: working_directory.map(str::to_owned),
            created_at: now,
            last_attached_at: now,
        })
        .map_err(|error| match error {
            ruserbox_storage::Error::SessionLimit => {
                "Forget an older Zellij session before remembering another".into()
            }
            error => storage_error(error),
        })
}

pub(crate) fn sessions(store: &ClientStore, host_id: &str) -> Result<Vec<ZellijSession>, String> {
    store.zellij_sessions(host_id).map_err(storage_error)
}

pub(crate) fn forget_session(
    store: &ClientStore,
    host_id: &str,
    session: &str,
) -> Result<(), String> {
    store
        .forget_zellij_session(host_id, session)
        .map(drop)
        .map_err(storage_error)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::{NewHost, login, save};
    use super::*;
    use crate::services::openssh_tests::TestDevice;

    fn draft(name: &str, address: &str, password: Option<&str>) -> NewHost {
        NewHost {
            endpoint: Endpoint::new("quick-connect", address, 22, "ops").unwrap(),
            name: name.into(),
            tags: vec!["lab".into()],
            password: password.map(|p| Zeroizing::new(p.into())),
            jumps: Vec::new(),
        }
    }

    fn store() -> (tempfile::TempDir, ClientStore) {
        let dir = tempfile::tempdir().unwrap();
        let db =
            ClientStore::create(&dir.path().join("client.redb"), &TestDevice::default()).unwrap();
        (dir, db)
    }

    fn edit_of(host: &SavedHost, address: &str, authentication: AuthChange) -> HostDraft {
        HostDraft {
            endpoint: Endpoint::new(&host.id, address, 2222, "admin").unwrap(),
            name: "edited".into(),
            tags: parse_tags("prod, 数据库,prod").unwrap(),
            authentication,
            jumps: None,
        }
    }

    fn ed25519_wire(seed: u8) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(&11u32.to_be_bytes());
        wire.extend_from_slice(b"ssh-ed25519");
        wire.extend_from_slice(&32u32.to_be_bytes());
        wire.extend_from_slice(&[seed; 32]);
        wire
    }

    #[test]
    fn tags_are_trimmed_deduplicated_and_bounded() {
        assert_eq!(
            parse_tags(" a ,b，a,, ").unwrap(),
            ["a".to_owned(), "b".to_owned()]
        );
        assert!(parse_tags(&"x".repeat(65)).is_err());
        let many = (0..=MAX_TAGS).map(|i| i.to_string()).collect::<Vec<_>>();
        assert!(parse_tags(&many.join(",")).is_err());
    }

    #[test]
    fn edits_keep_identity_require_the_reviewed_revision_and_switch_credentials() {
        let (_dir, db) = store();
        let saved = save(&db, draft("before", "a.example", Some("old password"))).unwrap();
        let edited = update(&db, &saved, edit_of(&saved, "b.example", AuthChange::Keep)).unwrap();
        assert_eq!(edited.id, saved.id);
        assert_eq!(edited.name, "edited");
        assert_eq!(edited.tags, ["prod", "数据库"]);
        assert_eq!(
            edited.ssh.as_ref().unwrap().endpoint.label(),
            "admin@b.example:2222"
        );
        assert_eq!(
            update(&db, &saved, edit_of(&saved, "c.example", AuthChange::Keep)).err(),
            Some("The machine changed. Select it again before editing".into())
        );
        // The stored password follows the edit.
        let (_, resolved) = login(&db, edited.clone(), None).unwrap();
        assert!(matches!(
            resolved.login.credential,
            Credential::Password(p) if p.as_str() == "old password"
        ));

        let prompted = update(
            &db,
            &edited,
            edit_of(&edited, "b.example", AuthChange::PromptPassword),
        )
        .unwrap();
        assert_eq!(db.credential_count().unwrap(), 0);
        assert!(login(&db, prompted.clone(), None).is_err());

        let stored = update(
            &db,
            &prompted,
            edit_of(
                &prompted,
                "b.example",
                AuthChange::StorePassword(Zeroizing::new("new password".into())),
            ),
        )
        .unwrap();
        let (_, resolved) = login(&db, stored.clone(), None).unwrap();
        assert!(matches!(
            resolved.login.credential,
            Credential::Password(p) if p.as_str() == "new password"
        ));
        assert!(
            update(
                &db,
                &stored,
                edit_of(
                    &stored,
                    "b.example",
                    AuthChange::ImportKey(Zeroizing::new("not a key".into()))
                )
            )
            .is_err()
        );
        assert_eq!(db.credential_count().unwrap(), 1);

        let mut wrong = edit_of(&stored, "b.example", AuthChange::Keep);
        wrong.endpoint = Endpoint::new("another-id", "b.example", 22, "admin").unwrap();
        assert!(update(&db, &stored, wrong).is_err());
    }

    #[test]
    fn deletion_refuses_jump_targets_and_search_filters_by_terms_and_tags() {
        let (_dir, db) = store();
        let bastion = save(&db, draft("Bastion", "gw.example", None)).unwrap();
        let mut target = draft("Database primary", "db1.example", None);
        target.tags = vec!["DB".into(), "prod".into()];
        target.jumps.push(bastion.id.clone());
        let target = save(&db, target).unwrap();
        assert_eq!(target.jumps, std::slice::from_ref(&bastion.id));

        let found = search(&db, None, &HostFilter::parse("tag:db primary")).unwrap();
        assert_eq!(found.hosts.len(), 1);
        assert_eq!(found.hosts[0].id, target.id);
        assert!(
            search(&db, None, &HostFilter::parse("tag:db gw"))
                .unwrap()
                .hosts
                .is_empty()
        );
        assert_eq!(
            search(&db, None, &HostFilter::parse("EXAMPLE"))
                .unwrap()
                .hosts
                .len(),
            2
        );
        assert_eq!(
            db.host_tags().unwrap(),
            ["DB", "lab", "prod"].map(String::from)
        );

        assert_eq!(
            delete(&db, &bastion).err(),
            Some("Another machine uses this one as a jump host".into())
        );
        // Dropping the route releases the bastion.
        let mut route = edit_of(&target, "db1.example", AuthChange::Keep);
        route.jumps = Some(Vec::new());
        let target = update(&db, &target, route).unwrap();
        assert!(target.jumps.is_empty());
        assert!(db.host_jumps(&target.id).unwrap().is_empty());
        delete(&db, &bastion).unwrap();
        delete(&db, &target).unwrap();
        assert_eq!(db.host_count().unwrap(), 0);
    }

    #[test]
    fn trust_replacement_forgets_only_reviewed_pins() {
        let (_dir, db) = store();
        let saved = save(&db, draft("pinned", "pin.example", None)).unwrap();
        let endpoint = crate::services::endpoint(&saved.ssh.as_ref().unwrap().endpoint.host);
        db.remember_host_key(endpoint, "ssh-ed25519", &ed25519_wire(1))
            .unwrap();
        let review = trust_review(&db, saved.clone()).unwrap();
        assert_eq!(review.fingerprints.len(), 1);
        assert_eq!(review.fingerprints[0].0, "ssh-ed25519");
        assert!(review.fingerprints[0].1.starts_with("SHA256:"));

        // A pin that appears after the review blocks the replacement.
        db.remember_host_key(endpoint, "ssh-rsa", b"opaque")
            .unwrap();
        assert!(replace_trust(&db, review).is_err());
        let review = trust_review(&db, saved.clone()).unwrap();
        assert!(
            review
                .fingerprints
                .iter()
                .any(|(_, fingerprint)| fingerprint == "unreadable stored key")
        );
        assert_eq!(replace_trust(&db, review).unwrap(), 2);
        assert!(trust_review(&db, saved).unwrap().fingerprints.is_empty());
    }

    #[test]
    fn zellij_associations_belong_to_a_saved_machine() {
        let (_dir, db) = store();
        let saved = save(&db, draft("zellij", "z.example", None)).unwrap();
        remember_session(&db, &saved.id, "work", Some("/srv/app")).unwrap();
        remember_session(&db, &saved.id, "logs", None).unwrap();
        let names = sessions(&db, &saved.id)
            .unwrap()
            .into_iter()
            .map(|s| s.session)
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"work".to_owned()));
        forget_session(&db, &saved.id, "work").unwrap();
        assert_eq!(sessions(&db, &saved.id).unwrap().len(), 1);
        assert!(remember_session(&db, "host-missing", "x", None).is_err());
        delete(&db, &saved).unwrap();
        assert!(sessions(&db, &saved.id).unwrap().is_empty());
    }
}
