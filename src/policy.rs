//! Local policy profiles. Effective rights = Redmine user rights AND the profile; the profile is never a security boundary
//! against a caller that can pick another profile or edit config (see docs/security.md).
use crate::ops::{Error, Spec};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Profile {
    ReadOnly,
    Developer,
    Operator,
    Full,
}

pub const KNOWN: &[&str] = &[
    "discovery",
    "batch.read",
    "issues.read",
    "issues.write",
    "issues.delete",
    "issues.notes.write",
    "issues.relations.write",
    "projects.read",
    "projects.write",
    "users.read",
    "time.read",
    "time.write",
    "time.delete",
    "wiki.read",
    "wiki.write",
    "attachments.read",
    "attachments.write",
    "memberships.write",
    "connections.use",
    "extensions.manage",
    "extensions.run",
];
const READ: &[&str] = &[
    "discovery",
    "batch.read",
    "issues.read",
    "projects.read",
    "users.read",
    "time.read",
    "wiki.read",
    "attachments.read",
    "extensions.run",
];
const DEV: &[&str] = &[
    "issues.write",
    "issues.notes.write",
    "issues.relations.write",
    "time.write",
];
const OPS: &[&str] = &[
    "projects.write",
    "wiki.write",
    "attachments.write",
    "memberships.write",
    "issues.delete",
    "time.delete",
    "connections.use",
    "extensions.manage",
];

impl Profile {
    pub const DEFAULT: Profile = Profile::ReadOnly;
    pub fn parse(s: &str) -> Option<Profile> {
        Some(match s {
            "readonly" => Profile::ReadOnly,
            "developer" => Profile::Developer,
            "operator" => Profile::Operator,
            "full" => Profile::Full,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Profile::ReadOnly => "readonly",
            Profile::Developer => "developer",
            Profile::Operator => "operator",
            Profile::Full => "full",
        }
    }
    /// Unknown capabilities are denied for every profile, `full` included.
    pub fn allows(self, perm: &str) -> bool {
        if !KNOWN.contains(&perm) {
            return false;
        }
        match self {
            Profile::ReadOnly => READ.contains(&perm),
            Profile::Developer => READ.contains(&perm) || DEV.contains(&perm),
            Profile::Operator => READ.contains(&perm) || DEV.contains(&perm) || OPS.contains(&perm),
            Profile::Full => true,
        }
    }
}

/// Profile from `--profile`, else `REDMINE_TUI_PROFILE`, else readonly.
pub fn resolve(flag: Option<&str>, env: Option<&str>) -> Result<Profile, Error> {
    match flag.or(env).filter(|s| !s.is_empty()) {
        None => Ok(Profile::DEFAULT),
        Some(n) => Profile::parse(n).ok_or_else(|| {
            let mut e = Error::validation("unknown_profile", &format!("unknown profile '{n}'"));
            e.details = json!({"allowed": ["readonly", "developer", "operator", "full"]});
            e
        }),
    }
}

/// `--store-secret` runs before any Connection and is not a registry operation. A caller that set a profile in the
/// environment (a runner that confines an Agent) must hold `connections.use` (operator) to replace a Credential; an
/// unset profile is a person or the Herdr plugin and keeps working. The route takes no options, so there is no
/// `--profile` for it; the profile stays caller-chosen like everywhere else (docs/security.md).
pub fn check_store_secret(env: Option<&str>) -> Result<(), Error> {
    match env.filter(|s| !s.is_empty()) {
        None => Ok(()),
        Some(n) => match Profile::parse(n) {
            Some(p) if p.allows("connections.use") => Ok(()),
            _ => {
                let mut e = Error::new(
                    "policy_denied",
                    &format!("profile '{n}' does not allow --store-secret (needs connections.use)"),
                    4,
                    false,
                );
                e.details = json!({"profile": n, "operation": "--store-secret", "permission": "connections.use"});
                Err(e)
            }
        },
    }
}

pub fn is_write(spec: &Spec) -> bool {
    spec.destructive || spec.permission.ends_with(".write") || spec.permission == "connections.use"
}

/// Runs before any network access.
pub fn check(profile: Profile, spec: &Spec) -> Result<(), Error> {
    if profile.allows(spec.permission) {
        return Ok(());
    }
    let unknown = !KNOWN.contains(&spec.permission);
    let (code, msg) = if unknown {
        (
            "unknown_capability",
            format!(
                "operation '{}' needs unknown permission '{}'",
                spec.name, spec.permission
            ),
        )
    } else {
        (
            "policy_denied",
            format!(
                "profile '{}' does not allow '{}' (needs {})",
                profile.name(),
                spec.name,
                spec.permission
            ),
        )
    };
    let mut e = Error::new(code, &msg, 4, false);
    e.details = json!({"profile": profile.name(), "operation": spec.name, "permission": spec.permission, "enforced": "local policy, before any request"});
    Err(e)
}

/// Extension commands: `read` runs under every profile, `write` needs `operator` (the host cannot tell what an
/// executable really does, so an unreviewed write is not `developer` material), except a non-destructive command the
/// extension declared as the `move` of a Screen or Scope (ADR-0016): moving an Issue is `developer` material, like the
/// core's own issue writes. Any other access is unknown and denied.
pub fn check_extension(
    profile: Profile,
    op: &str,
    permission: &str,
    access: &str,
    declared_move: bool,
) -> Result<(), Error> {
    // The permission must be `<ext>.<name>` in the namespace of the command's own extension: a core permission
    // ("issues.read") or another extension's is never honoured here, whatever a manifest declares.
    let own = op.split_once('.').map(|(ext, _)| ext);
    let namespaced = permission
        .split_once('.')
        .is_some_and(|(ext, name)| Some(ext) == own && !name.is_empty() && !name.contains('.'))
        && !KNOWN.contains(&permission);
    if !namespaced {
        let mut e = Error::new(
            "unknown_capability",
            &format!(
                "extension command '{op}' declares permission '{permission}' outside its own namespace"
            ),
            4,
            false,
        );
        e.details = json!({"profile": profile.name(), "operation": op, "permission": permission});
        return Err(e);
    }
    let ok = match access {
        "read" => true,
        "write" => {
            matches!(profile, Profile::Operator | Profile::Full)
                || (declared_move && profile == Profile::Developer)
        }
        _ => {
            let mut e = Error::new(
                "unknown_capability",
                &format!("extension command '{op}' declares unknown access '{access}'"),
                4,
                false,
            );
            e.details =
                json!({"profile": profile.name(), "operation": op, "permission": permission});
            return Err(e);
        }
    };
    if ok {
        return Ok(());
    }
    let mut e = Error::new(
        "policy_denied",
        &format!(
            "profile '{}' does not allow extension command '{op}' (needs {permission}, a write: operator, or developer for a declared move)",
            profile.name()
        ),
        4,
        false,
    );
    e.details = json!({"profile": profile.name(), "operation": op, "permission": permission, "enforced": "local policy, before the extension starts"});
    Err(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::REGISTRY;
    fn spec(n: &str) -> &'static Spec {
        REGISTRY.iter().find(|s| s.name == n).unwrap()
    }

    #[test]
    fn readonly_reads_but_cannot_write() {
        assert!(check(Profile::ReadOnly, spec("user.me")).is_ok());
        assert!(check(Profile::ReadOnly, spec("commands")).is_ok());
        let e = check(Profile::ReadOnly, spec("issue.note.add")).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("policy_denied", 4));
    }

    #[test]
    fn developer_writes_notes_but_cannot_delete() {
        assert!(check(Profile::Developer, spec("issue.note.add")).is_ok());
        assert_eq!(
            check(Profile::Developer, spec("issue.delete"))
                .unwrap_err()
                .code,
            "policy_denied"
        );
    }

    #[test]
    fn core_writes_need_developer_and_reads_stay_readonly() {
        for op in [
            "issue.create",
            "issue.update",
            "issue.note.add",
            "issue.relation.add",
            "issue.relation.remove",
        ] {
            assert_eq!(
                check(Profile::ReadOnly, spec(op)).unwrap_err().code,
                "policy_denied",
                "{op}"
            );
            assert!(check(Profile::Developer, spec(op)).is_ok(), "{op}");
            assert!(is_write(spec(op)), "{op}");
        }
        for op in ["issue.note.list", "issue.relation.list"] {
            assert!(check(Profile::ReadOnly, spec(op)).is_ok(), "{op}");
            assert!(!is_write(spec(op)), "{op}");
        }
    }

    #[test]
    fn operator_and_full_may_delete() {
        assert!(check(Profile::Operator, spec("issue.delete")).is_ok());
        assert!(check(Profile::Full, spec("issue.delete")).is_ok());
    }

    #[test]
    fn unknown_capability_denied_even_for_full() {
        assert!(!Profile::Full.allows("billing.write"));
        let s = Spec {
            name: "x.y",
            resource: "x",
            summary: "",
            permission: "billing.write",
            destructive: false,
        };
        assert_eq!(
            check(Profile::Full, &s).unwrap_err().code,
            "unknown_capability"
        );
    }

    #[test]
    fn connection_use_needs_operator() {
        assert!(check(Profile::Developer, spec("connection.use")).is_err());
        assert!(check(Profile::Operator, spec("connection.use")).is_ok());
    }

    #[test]
    fn time_writes_need_developer_but_deletes_and_project_resources_need_operator() {
        for op in [
            "time.list",
            "time.get",
            "time.summary",
            "time.activity.list",
            "version.list",
            "version.get",
            "category.list",
            "category.get",
        ] {
            assert!(check(Profile::ReadOnly, spec(op)).is_ok(), "{op}");
            assert!(!is_write(spec(op)), "{op}");
        }
        for op in ["time.log", "time.update"] {
            assert_eq!(
                check(Profile::ReadOnly, spec(op)).unwrap_err().code,
                "policy_denied",
                "{op}"
            );
            assert!(check(Profile::Developer, spec(op)).is_ok(), "{op}");
        }
        for op in [
            "time.delete",
            "version.create",
            "version.update",
            "version.delete",
            "category.create",
            "category.update",
            "category.delete",
        ] {
            assert_eq!(
                check(Profile::Developer, spec(op)).unwrap_err().code,
                "policy_denied",
                "{op}"
            );
            assert!(check(Profile::Operator, spec(op)).is_ok(), "{op}");
            assert!(is_write(spec(op)), "{op}");
        }
        for op in ["time.delete", "version.delete", "category.delete"] {
            assert!(spec(op).destructive, "{op}");
        }
    }

    #[test]
    fn wiki_and_attachment_reads_are_readonly_and_every_write_needs_operator() {
        for op in [
            "wiki.list",
            "wiki.get",
            "attachment.get",
            "attachment.download",
        ] {
            assert!(check(Profile::ReadOnly, spec(op)).is_ok(), "{op}");
            assert!(!is_write(spec(op)), "{op}");
        }
        for op in [
            "wiki.update",
            "wiki.delete",
            "attachment.upload",
            "attachment.attach",
            "attachment.delete",
        ] {
            for p in [Profile::ReadOnly, Profile::Developer] {
                assert_eq!(
                    check(p, spec(op)).unwrap_err().code,
                    "policy_denied",
                    "{op}"
                );
            }
            assert!(check(Profile::Operator, spec(op)).is_ok(), "{op}");
            assert!(is_write(spec(op)), "{op}");
        }
        for op in ["wiki.delete", "attachment.delete"] {
            assert!(spec(op).destructive, "{op}");
        }
    }

    #[test]
    fn membership_and_role_reads_are_readonly_and_every_membership_write_needs_operator() {
        for op in ["membership.list", "membership.get", "role.list", "role.get"] {
            assert!(check(Profile::ReadOnly, spec(op)).is_ok(), "{op}");
            assert!(!is_write(spec(op)), "{op}");
            assert_eq!(spec(op).permission, "projects.read", "{op}");
        }
        for op in ["membership.add", "membership.update", "membership.remove"] {
            for p in [Profile::ReadOnly, Profile::Developer] {
                assert_eq!(
                    check(p, spec(op)).unwrap_err().code,
                    "policy_denied",
                    "{op}"
                );
            }
            assert!(check(Profile::Operator, spec(op)).is_ok(), "{op}");
            assert!(check(Profile::Full, spec(op)).is_ok(), "{op}");
            assert!(is_write(spec(op)), "{op}");
            assert_eq!(spec(op).permission, "memberships.write", "{op}");
        }
        assert!(spec("membership.remove").destructive);
        assert!(!spec("membership.add").destructive);
        assert!(!spec("membership.update").destructive);
    }

    #[test]
    fn extension_commands_map_access_to_profiles_and_unknown_access_is_denied() {
        let go = |p, access| check_extension(p, "acme.x", "acme.perm", access, false);
        for p in [
            Profile::ReadOnly,
            Profile::Developer,
            Profile::Operator,
            Profile::Full,
        ] {
            assert!(go(p, "read").is_ok(), "{p:?}");
            assert_eq!(go(p, "root").unwrap_err().code, "unknown_capability");
        }
        for p in [Profile::ReadOnly, Profile::Developer] {
            let e = go(p, "write").unwrap_err();
            assert_eq!((e.code.as_str(), e.exit_code()), ("policy_denied", 4));
            assert_eq!(e.details["permission"], "acme.perm");
        }
        assert!(go(Profile::Operator, "write").is_ok());
        assert!(go(Profile::Full, "write").is_ok());
    }

    #[test]
    fn a_declared_move_is_developer_material_but_never_for_readonly() {
        let mv = |p| check_extension(p, "acme.x", "acme.perm", "write", true);
        assert!(mv(Profile::Developer).is_ok());
        assert_eq!(mv(Profile::ReadOnly).unwrap_err().code, "policy_denied");
    }

    #[test]
    fn an_extension_permission_outside_its_own_namespace_is_denied_for_every_profile() {
        for p in [
            Profile::ReadOnly,
            Profile::Developer,
            Profile::Operator,
            Profile::Full,
        ] {
            for perm in ["issues.read", "other.read", "acme", "acme.a.b", "acme."] {
                let e = check_extension(p, "acme.x", perm, "read", false).unwrap_err();
                assert_eq!(
                    (e.code.as_str(), e.exit_code()),
                    ("unknown_capability", 4),
                    "{p:?} {perm}"
                );
            }
            assert!(check_extension(p, "acme.x", "acme.read", "read", false).is_ok());
        }
    }

    #[test]
    fn profile_resolution() {
        assert_eq!(resolve(None, None).unwrap(), Profile::ReadOnly);
        assert_eq!(
            resolve(Some("full"), Some("readonly")).unwrap(),
            Profile::Full
        );
        assert_eq!(
            resolve(None, Some("developer")).unwrap(),
            Profile::Developer
        );
        let e = resolve(Some("root"), None).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_profile", 2));
    }

    #[test]
    fn every_registry_permission_is_known() {
        for s in REGISTRY {
            assert!(KNOWN.contains(&s.permission), "{}", s.name);
        }
    }

    #[test]
    fn write_classification() {
        assert!(is_write(spec("issue.delete")) && is_write(spec("issue.note.add")));
        assert!(!is_write(spec("user.me")));
    }
}
