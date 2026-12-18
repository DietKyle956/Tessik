//! Closed V1 egress allowlist (ADR 0011, "Local-only egress").
//!
//! This module is the single pure policy definition of every external
//! destination a Tessik process may contact in V1:
//!
//! - DeepSeek model and key-verification requests at
//!   [`DEEPSEEK_API_ORIGIN`].
//! - z.AI model and key-verification requests at [`ZAI_API_ORIGIN`].
//! - Pinned OMP's built-in model catalog refresh at
//!   [`OMP_CATALOG_REFRESH_HOST`] (accepted unavoidable path).
//! - The user-configured self-hosted relay origin.
//! - The project-operated push gateway origin at [`PUSH_GATEWAY_PATH`].
//! - GitHub API/PR/webhook calls and webhook ingress, and Curved REST calls,
//!   to their configured hosts (owned by TES-17).
//! - The paired local phone inbound TLS listener on loopback plus one chosen
//!   private address, with local mDNS/Bonjour announcements.
//!
//! There are deliberately no telemetry, analytics, diagnostics-upload,
//! update-check, web-search, Tailscale, STUN/ICE, router port-mapping, or
//! unspecified default destinations. Adding any default destination requires
//! a new ADR.
//!
//! Local JEV / System One is **not** part of the V1 allowlist; it is deferred
//! per ADR 0011's "System One deferral" and re-enters only under a future
//! decision.

/// DeepSeek API origin
/// (`https://api.deepseek.com`), used by OMP model requests and the Hub's
/// minimal key-verification request (ADR 0011).
pub const DEEPSEEK_API_ORIGIN: &str = "https://api.deepseek.com";

/// z.AI Anthropic-compatible API origin
/// (`https://api.z.ai/api/anthropic`), used by OMP model requests and the
/// Hub's minimal key-verification request (ADR 0011).
pub const ZAI_API_ORIGIN: &str = "https://api.z.ai/api/anthropic";

/// Host for the pinned OMP binary's built-in background model catalog refresh
/// (`pi.dev`), accepted as an unavoidable enumerated egress path (ADR 0011).
/// The exact request path belongs to the pinned OMP binary; no Hub behavior
/// depends on the refresh.
pub const OMP_CATALOG_REFRESH_HOST: &str = "pi.dev";

/// Path on the project-operated `tessik-push` gateway that receives the Hub's
/// sealed push posts (`/v1/push`, ADR 0010/0011). The gateway origin is
/// configured and has no hardcoded default.
pub const PUSH_GATEWAY_PATH: &str = "/v1/push";

/// Bonjour/mDNS service type announced locally by the Hub for the paired local
/// phone (`_tessik._tcp`, ADR 0010/0011). Announcements carry no secret and
/// name no external destination.
pub const PAIRED_PHONE_BONJOUR_SERVICE: &str = "_tessik._tcp";

/// Enumerated V1 egress destination class (ADR 0011).
///
/// The set is closed: [`EgressClass::ALL`] is the complete allowlist and no
/// catch-all or unspecified variant exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EgressClass {
    /// DeepSeek model and key-verification requests at
    /// [`DEEPSEEK_API_ORIGIN`].
    DeepSeek,
    /// z.AI model and key-verification requests at [`ZAI_API_ORIGIN`].
    ZAi,
    /// Pinned OMP model catalog refresh at [`OMP_CATALOG_REFRESH_HOST`].
    OmpModelCatalogRefresh,
    /// User-configured self-hosted relay origin (outbound TLS tunnel, sealed
    /// mailbox traffic, and webhook delivery fetch). No hardcoded default.
    SelfHostedRelay,
    /// Project-operated push gateway at a configured origin with sealed pushes
    /// posted to [`PUSH_GATEWAY_PATH`]. No hardcoded default origin.
    PushGateway,
    /// GitHub API, PR/webhook calls, and webhook ingress received through the
    /// relay or an optional direct Hub URL, owned by TES-17. The GitHub host
    /// is configured/deployment-specific; no hardcoded default origin.
    GitHub,
    /// Curved REST calls to the configured `curved_base_url` origin, owned by
    /// TES-17. No hardcoded default origin.
    Curved,
    /// Inbound paired local phone TLS 1.3 listener on loopback plus one chosen
    /// private address, and local mDNS/Bonjour announcements carrying no
    /// secret. There is no hardcoded external destination.
    PairedLocalPhone,
}

impl EgressClass {
    /// The complete V1 egress allowlist, in ADR 0011 order.
    pub const ALL: [Self; 8] = [
        Self::DeepSeek,
        Self::ZAi,
        Self::OmpModelCatalogRefresh,
        Self::SelfHostedRelay,
        Self::PushGateway,
        Self::GitHub,
        Self::Curved,
        Self::PairedLocalPhone,
    ];

    /// Whether this class requires an explicitly configured remote origin
    /// rather than a hardcoded core constant.
    ///
    /// Configured classes have no default destination in core. The paired
    /// local phone is local (loopback/private listener and mDNS) rather than
    /// a configured remote origin.
    pub const fn requires_configured_origin(self) -> bool {
        match self {
            Self::SelfHostedRelay | Self::PushGateway | Self::GitHub | Self::Curved => true,
            Self::DeepSeek | Self::ZAi | Self::OmpModelCatalogRefresh | Self::PairedLocalPhone => {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEEPSEEK_API_ORIGIN, EgressClass, OMP_CATALOG_REFRESH_HOST, PAIRED_PHONE_BONJOUR_SERVICE,
        PUSH_GATEWAY_PATH, ZAI_API_ORIGIN,
    };

    #[test]
    fn hardcoded_endpoints_match_adr_0011() {
        assert_eq!(DEEPSEEK_API_ORIGIN, "https://api.deepseek.com");
        assert_eq!(ZAI_API_ORIGIN, "https://api.z.ai/api/anthropic");
        assert_eq!(OMP_CATALOG_REFRESH_HOST, "pi.dev");
        assert_eq!(PUSH_GATEWAY_PATH, "/v1/push");
        assert_eq!(PAIRED_PHONE_BONJOUR_SERVICE, "_tessik._tcp");
    }

    #[test]
    fn v1_egress_classes_cover_the_complete_adr_0011_set() {
        use EgressClass::*;
        assert_eq!(
            EgressClass::ALL,
            [
                DeepSeek,
                ZAi,
                OmpModelCatalogRefresh,
                SelfHostedRelay,
                PushGateway,
                GitHub,
                Curved,
                PairedLocalPhone,
            ]
        );

        // Exhaustive match without a wildcard: adding a new class requires
        // updating this test and the ADR.
        let labels = EgressClass::ALL.map(|class| match class {
            DeepSeek => "deepseek",
            ZAi => "zai",
            OmpModelCatalogRefresh => "omp-catalog-refresh",
            SelfHostedRelay => "self-hosted-relay",
            PushGateway => "push-gateway",
            GitHub => "github",
            Curved => "curved",
            PairedLocalPhone => "paired-local-phone",
        });
        assert_eq!(
            labels,
            [
                "deepseek",
                "zai",
                "omp-catalog-refresh",
                "self-hosted-relay",
                "push-gateway",
                "github",
                "curved",
                "paired-local-phone",
            ]
        );
    }

    #[test]
    fn forbidden_default_classes_and_local_jev_are_absent() {
        let labels = EgressClass::ALL.map(|class| match class {
            EgressClass::DeepSeek => "deepseek",
            EgressClass::ZAi => "zai",
            EgressClass::OmpModelCatalogRefresh => "omp-catalog-refresh",
            EgressClass::SelfHostedRelay => "self-hosted-relay",
            EgressClass::PushGateway => "push-gateway",
            EgressClass::GitHub => "github",
            EgressClass::Curved => "curved",
            EgressClass::PairedLocalPhone => "paired-local-phone",
        });

        for forbidden in [
            "telemetry",
            "update",
            "analytics",
            "diagnostics",
            "web-search",
            "tailscale",
            "stun",
            "ice",
            "port-mapping",
            "unspecified",
            "local-jev",
            "system-one",
        ] {
            assert!(
                !labels.iter().any(|label| label.contains(forbidden)),
                "forbidden destination class `{forbidden}` must be absent"
            );
        }
    }

    #[test]
    fn configured_classes_have_no_hardcoded_default_origin() {
        use EgressClass::*;
        assert!(SelfHostedRelay.requires_configured_origin());
        assert!(PushGateway.requires_configured_origin());
        assert!(GitHub.requires_configured_origin());
        assert!(Curved.requires_configured_origin());

        assert!(!DeepSeek.requires_configured_origin());
        assert!(!ZAi.requires_configured_origin());
        assert!(!OmpModelCatalogRefresh.requires_configured_origin());
        assert!(!PairedLocalPhone.requires_configured_origin());
    }
}
