//! Compile-time distribution edition and update policy seam.
//!
//! RC7 introduces the seam only: the default build is [`Edition::Direct`] and
//! behaves exactly like before (GitHub updates, DOOM included, gating off).
//! Paid/Storefront variants are selected at compile time via cargo features
//! (`edition-free`, `edition-shareware`, `edition-steam`) so a release binary
//! can never be switched into a paid mode by a runtime environment variable.

/// Distribution edition compiled into this binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    /// Default build: GitHub releases, all features unlocked, DOOM included.
    Direct,
    /// User Market free build: same feature set, stable channel by default.
    Free,
    /// User Market shareware build: licensed extras (gating enabled).
    Shareware,
    /// Steam build: no self-updater, no DOOM, entitlements from Steamworks.
    Steam,
}

impl Edition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Free => "free",
            Self::Shareware => "shareware",
            Self::Steam => "steam",
        }
    }

    #[allow(dead_code)] // used by tests and future build-tooling (RC9 variants)
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "direct" => Some(Self::Direct),
            "free" => Some(Self::Free),
            "shareware" => Some(Self::Shareware),
            "steam" => Some(Self::Steam),
            _ => None,
        }
    }

    /// True for editions where licensed modules are restricted by entitlements.
    pub const fn gating_enabled(self) -> bool {
        matches!(self, Self::Shareware | Self::Steam)
    }

    /// Steam builds must not ship or launch the DOOM easter egg.
    pub const fn includes_doom(self) -> bool {
        !matches!(self, Self::Steam)
    }

    /// Default update channel label for this edition (used by RC9 variants;
    /// the default Direct build keeps its existing user setting).
    #[allow(dead_code)] // used by the main binary; unused by the small helper binary
    pub const fn default_channel(self) -> &'static str {
        match self {
            Self::Direct => "prerelease",
            Self::Free => "stable",
            Self::Shareware => "stable",
            Self::Steam => "steam",
        }
    }

    pub const fn note(self) -> &'static str {
        match self {
            Self::Direct | Self::Free => "Все функции доступны; гейтинг не включён.",
            Self::Shareware => "Shareware-редакция: платные модули требуют лицензию.",
            Self::Steam => "Steam-редакция: права определяются через Steamworks.",
        }
    }

    /// Human-readable edition title for the About / Credit screen.
    #[allow(dead_code)] // unused by the small dsm-security helper binary
    pub const fn title(self) -> &'static str {
        match self {
            Self::Direct => "Direct (напрямую)",
            Self::Free => "Free (бесплатная)",
            Self::Shareware => "Shareware",
            Self::Steam => "Steam",
        }
    }
}

/// What this edition may do with updates and bundled content. Pure data so
/// scripts/tests and the updater can share one source of truth.
#[allow(dead_code)] // unused by the small dsm-security helper binary
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdatePolicy {
    /// In-app self-update of the core (MSI/portable) is allowed.
    pub self_update: bool,
    /// Extension modules can be installed/updated by the GitHub manifest updater.
    pub extension_updates: bool,
    /// The optional HID driver module can be updated by the manifest updater.
    pub driver_updates: bool,
    /// DOOM files are part of the installed payload.
    pub include_doom: bool,
    /// Licensed products are restricted by entitlements.
    pub gating_enabled: bool,
    /// Default channel label for this edition.
    pub default_channel: &'static str,
}

#[allow(dead_code)] // unused by the small dsm-security helper binary
pub const fn policy_for(edition: Edition) -> UpdatePolicy {
    let self_update = !matches!(edition, Edition::Steam);
    UpdatePolicy {
        self_update,
        extension_updates: self_update,
        driver_updates: self_update,
        include_doom: edition.includes_doom(),
        gating_enabled: edition.gating_enabled(),
        default_channel: edition.default_channel(),
    }
}

// Multiple edition features in one build are a configuration error: refuse to
// guess which storefront/update policy the binary belongs to.
#[cfg(any(
    all(feature = "edition-free", feature = "edition-shareware"),
    all(feature = "edition-free", feature = "edition-steam"),
    all(feature = "edition-shareware", feature = "edition-steam")
))]
compile_error!("enable at most one of edition-free / edition-shareware / edition-steam");

/// Edition selected at compile time (default: Direct).
pub const fn current() -> Edition {
    #[cfg(feature = "edition-steam")]
    {
        Edition::Steam
    }
    #[cfg(all(
        feature = "edition-shareware",
        not(feature = "edition-steam"),
        not(feature = "edition-free")
    ))]
    {
        Edition::Shareware
    }
    #[cfg(all(
        feature = "edition-free",
        not(feature = "edition-steam"),
        not(feature = "edition-shareware")
    ))]
    {
        Edition::Free
    }
    #[cfg(not(any(
        feature = "edition-free",
        feature = "edition-shareware",
        feature = "edition-steam"
    )))]
    {
        Edition::Direct
    }
}

#[allow(dead_code)] // unused by the small dsm-security helper binary
pub const fn current_policy() -> UpdatePolicy {
    policy_for(current())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editions_parse_and_serialize() {
        for (s, e) in [
            ("direct", Edition::Direct),
            ("free", Edition::Free),
            ("shareware", Edition::Shareware),
            ("STEAM", Edition::Steam),
            (" shareware ", Edition::Shareware),
        ] {
            assert_eq!(Edition::parse(s), Some(e));
            assert_eq!(e.as_str(), match e {
                Edition::Direct => "direct",
                Edition::Free => "free",
                Edition::Shareware => "shareware",
                Edition::Steam => "steam",
            });
        }
        assert_eq!(Edition::parse("enterprise"), None);
        assert_eq!(Edition::parse(""), None);
    }

    #[test]
    fn default_policy_matches_rc6_behavior() {
        let p = policy_for(Edition::Direct);
        assert!(p.self_update && p.extension_updates && p.driver_updates);
        assert!(p.include_doom);
        assert!(!p.gating_enabled);
        assert_eq!(p.default_channel, "prerelease");
        // Default compile has no edition feature -> Direct.
        assert_eq!(current(), Edition::Direct);
        assert_eq!(current_policy(), p);
    }

    #[test]
    fn free_is_unlocked_but_stable_and_steam_is_self_contained() {
        let free = policy_for(Edition::Free);
        assert!(!free.gating_enabled);
        assert!(free.include_doom);
        assert!(free.self_update);
        assert_eq!(free.default_channel, "stable");

        let share = policy_for(Edition::Shareware);
        assert!(share.gating_enabled);
        assert!(share.self_update);
        assert!(share.include_doom);
        assert_eq!(share.default_channel, "stable");

        let steam = policy_for(Edition::Steam);
        assert!(steam.gating_enabled);
        assert!(!steam.self_update);
        assert!(!steam.extension_updates);
        assert!(!steam.driver_updates);
        assert!(!steam.include_doom);
        assert_eq!(steam.default_channel, "steam");
    }

    #[test]
    fn edition_flags_and_notes_are_consistent() {
        assert!(!Edition::Direct.gating_enabled());
        assert!(!Edition::Free.gating_enabled());
        assert!(Edition::Shareware.gating_enabled());
        assert!(Edition::Steam.gating_enabled());
        assert!(Edition::Direct.includes_doom());
        assert!(!Edition::Steam.includes_doom());
        assert!(!Edition::Direct.note().contains("rc2"));
        assert!(!Edition::Shareware.note().contains("rc2"));
    }
}
