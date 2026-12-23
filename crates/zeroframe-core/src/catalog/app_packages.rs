//! Dynamic tweaks for installed Appx packages not covered by a core catalog entry (`apps.package.<Name>`).
//! Faithful Rust port of `Zeroframe.Core/Catalog/AppPackages.cs`.

use crate::catalog::guardrails::Guardrails;
use crate::catalog::known_apps::{AppRating, KnownApps};
use crate::catalog::tweak_catalog::TweakCatalog;
use crate::model::{Evidence, Operation, Source, Tier, Tweak, TweakScope, VanguardStatus};
use crate::platform::{Appx, AppxPackage, PlatformResult};

pub struct AppPackages;

impl AppPackages {
    pub const PREFIX: &'static str = "apps.package.";

    fn remove_source() -> Source {
        Source {
            label: "Microsoft: Remove-AppxPackage".to_owned(),
            url: "https://learn.microsoft.com/powershell/module/appx/remove-appxpackage".to_owned(),
        }
    }

    fn keep_removed_source() -> Source {
        Source {
            label: "Microsoft: Keep removed apps from returning during an update".to_owned(),
            url: "https://learn.microsoft.com/windows/application-management/remove-provisioned-apps-during-update"
                .to_owned(),
        }
    }

    pub fn id(package: &str) -> String {
        format!("{}{package}", Self::PREFIX)
    }

    pub fn is_package_id(id: &str) -> bool {
        id.starts_with(Self::PREFIX)
    }

    /// Compares tweak ids: case-insensitively when both are `apps.package.*` ids, case-sensitively otherwise.
    pub fn id_eq(a: &str, b: &str) -> bool {
        if Self::is_package_id(a) && Self::is_package_id(b) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    }

    /// Canonical key for hashing/deduplicating tweak ids with [`Self::id_eq`] semantics.
    pub fn id_key(id: &str) -> String {
        if Self::is_package_id(id) {
            id.to_ascii_lowercase()
        } else {
            id.to_owned()
        }
    }

    /// The package name an id refers to, or `None` when it isn't a valid `apps.package.<Name>` id.
    pub fn package(id: &str) -> Option<&str> {
        let rest = id.strip_prefix(Self::PREFIX)?;
        if Self::is_package_name(rest) {
            Some(rest)
        } else {
            None
        }
    }

    /// Package name rules: 3..=50 ASCII letters, digits, dots and dashes, not ending with a dot.
    pub fn is_package_name(name: &str) -> bool {
        (3..=50).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            && !name.ends_with('.')
    }

    /// Synthesizes a `Tweak` for `apps.package.<Name>`; returns `None` if invalid, on the keep list,
    /// or already removed by a catalog tweak.
    pub fn tweak(catalog: &TweakCatalog, id: &str) -> Option<Tweak> {
        let package = Self::package(id)?;
        if Guardrails::keep_reason(package).is_some() || catalog.removes(package) {
            return None;
        }
        let known = KnownApps::find(package);
        let title_name = known.map(|k| k.name).unwrap_or(package);
        let evidence = match known.map(|k| k.rating) {
            Some(AppRating::Safe) => Evidence::Recommended,
            Some(AppRating::Unsafe) => Evidence::Harmful,
            _ => Evidence::Situational,
        };
        let tier = if known.is_some_and(|k| k.rating == AppRating::Unsafe) {
            Tier::Expert
        } else {
            Tier::Moderate
        };
        let evidence_note = match known.map(|k| k.rating) {
            Some(AppRating::Safe) => "Win11Debloat rates it safe to remove.",
            Some(AppRating::Optional) => "Win11Debloat rates it optional to remove.",
            Some(AppRating::Unsafe) => "Win11Debloat rates it unsafe to remove.",
            None => "Win11Debloat doesn't rate it. Find out what it does before removing it.",
        };
        let mut sources = Vec::with_capacity(3);
        if known.is_some() {
            sources.push(KnownApps::source());
        }
        sources.push(Self::remove_source());
        sources.push(Self::keep_removed_source());

        Some(Tweak {
            id: id.to_owned(),
            category: "apps".to_owned(),
            title: format!("Remove {title_name}"),
            description: package.to_owned(),
            evidence,
            tier,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::Machine,
            requires_reboot: false,
            profiles: Vec::new(),
            applies_when: Vec::new(),
            depends_on: Vec::new(),
            ask_in_setup: false,
            loses: None,
            suggest_remove: false,
            evidence_note: evidence_note.to_owned(),
            undo_note: "Re-registers the app if its files remain; otherwise reinstall it."
                .to_owned(),
            sources,
            operations: vec![Operation::AppxRemove {
                name: package.to_owned(),
            }],
        })
    }

    /// Titles a dynamic app package tweak with Windows' display name when Win11Debloat doesn't name it.
    pub fn named(mut tweak: Tweak, display_name: Option<&str>) -> Tweak {
        if let Some(dn) = display_name.map(str::trim).filter(|s| !s.is_empty())
            && let Some(package) = Self::package(&tweak.id)
            && KnownApps::find(package).is_none()
        {
            tweak.title = format!("Remove {dn}");
        }
        tweak
    }

    /// Extracts Windows' display name from an `AppxRemove` journal snapshot (`installed[*].displayName`).
    pub fn removed_name_from_snapshot(
        op: &Operation,
        snapshot: Option<&serde_json::Value>,
    ) -> Option<String> {
        if !matches!(op, Operation::AppxRemove { .. }) {
            return None;
        }
        let installed = snapshot?.get("installed")?.as_array()?;
        for item in installed {
            if let Some(name) = item.get("displayName").and_then(|v| v.as_str())
                && !name.trim().is_empty()
            {
                return Some(name.to_owned());
            }
        }
        None
    }

    /// Why Zeroframe never removes an installed package, or `None` when allowed: kept, framework, or part of Windows.
    pub fn lock(package: &AppxPackage) -> Option<&'static str> {
        Guardrails::keep_reason(&package.name).or(if package.framework {
            Some("Other apps run on it")
        } else if package.system_signed || package.non_removable {
            Some("Part of Windows")
        } else {
            None
        })
    }

    /// Why Zeroframe never removes the package `id` names, as a sentence, when on the keep list.
    pub fn kept(id: &str) -> Option<String> {
        let package = Self::package(id)?;
        let reason = Guardrails::keep_reason(package)?;
        Some(Self::refusal(package, reason))
    }

    fn refusal(package: &str, reason: &str) -> String {
        format!("Zeroframe doesn't remove {package}. {reason}.")
    }

    /// Why a package can't be picked for removal on this PC, or `None` when pickable.
    pub fn unpickable(appx: &dyn Appx, package: &str) -> PlatformResult<Option<String>> {
        if let Some(kept) = Self::kept(&Self::id(package)) {
            return Ok(Some(kept));
        }
        let installed = appx.get_installed(package)?;
        if let Some(locked) = installed.iter().find_map(Self::lock) {
            return Ok(Some(Self::refusal(package, locked)));
        }
        let provisioned = appx.get_provisioned(package)?;
        if installed.is_empty() && provisioned.is_none_or(|p| p.is_empty()) {
            return Ok(Some(format!("Windows doesn't list {package} on this PC.")));
        }
        Ok(None)
    }

    /// The package's canonical name as Windows lists it, installed or provisioned.
    pub fn listed_name(appx: &dyn Appx, package: &str) -> PlatformResult<Option<String>> {
        if let Some(pkg) = appx.get_installed(package)?.into_iter().next() {
            return Ok(Some(pkg.name));
        }
        Ok(appx
            .get_provisioned(package)?
            .and_then(|list| list.into_iter().next().map(|p| p.display_name)))
    }
}

pub const PREFIX: &str = AppPackages::PREFIX;

pub fn is_package_id(id: &str) -> bool {
    AppPackages::is_package_id(id)
}

pub fn id_eq(a: &str, b: &str) -> bool {
    AppPackages::id_eq(a, b)
}

pub fn tweak(catalog: &TweakCatalog, id: &str) -> Option<Tweak> {
    AppPackages::tweak(catalog, id)
}

pub fn lock(pkg: &AppxPackage) -> Option<&'static str> {
    AppPackages::lock(pkg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_comparison_is_case_insensitive_only_for_package_ids() {
        assert!(is_package_id("apps.package.SpotifyAB.SpotifyMusic"));
        assert!(!is_package_id("apps.maps"));
        assert!(id_eq(
            "apps.package.SpotifyAB.SpotifyMusic",
            "apps.package.spotifyab.spotifymusic"
        ));
        assert!(!id_eq("apps.maps", "apps.MAPS"));
        assert!(!id_eq("apps.package.Foo", "apps.foo"));
    }

    #[test]
    fn package_name_and_lock_rules() {
        assert_eq!(
            AppPackages::package("apps.package.SpotifyAB.SpotifyMusic"),
            Some("SpotifyAB.SpotifyMusic")
        );
        assert_eq!(AppPackages::package("apps.package.ab"), None);
        assert_eq!(AppPackages::package("apps.package.bad."), None);
        assert_eq!(AppPackages::package("apps.package.bad/name"), None);

        let fw = AppxPackage {
            name: "Contoso.Runtime".into(),
            full_name: "Contoso.Runtime_1.0".into(),
            family_name: "Contoso.Runtime_abc".into(),
            install_location: None,
            non_removable: false,
            display_name: None,
            framework: true,
            system_signed: false,
        };
        assert_eq!(lock(&fw), Some("Other apps run on it"));

        let sys = AppxPackage {
            framework: false,
            system_signed: true,
            ..fw.clone()
        };
        assert_eq!(lock(&sys), Some("Part of Windows"));

        let edge = AppxPackage {
            name: "Microsoft.MicrosoftEdge.Stable".into(),
            framework: false,
            system_signed: false,
            ..fw
        };
        assert_eq!(lock(&edge), Some("Widgets and web apps need it"));
        assert!(
            AppPackages::kept("apps.package.Microsoft.MicrosoftEdge.Stable")
                .unwrap()
                .contains("Widgets and web apps need it")
        );
    }
}
