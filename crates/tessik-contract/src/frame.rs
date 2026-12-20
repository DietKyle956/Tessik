//! Shared Card frame containment constants (ADR 0006, 0009, 0011).
//!
//! The sandbox token allowlist, CSP directive values, parent frame source,
//! and fixed `tessik-frame://` origins live here once so every surface and
//! test asserts the same closed policy.

/// The only token allowed on the Card body frame `sandbox` attribute.
pub const FRAME_SANDBOX: &str = "allow-scripts";

/// CSP `default-src` value denying every source by default.
pub const FRAME_CSP_DEFAULT_SRC: &str = "'none'";

/// CSP `style-src` value permitting inline host and body styles.
pub const FRAME_CSP_STYLE_SRC: &str = "'unsafe-inline'";

/// CSP `img-src` value permitting only inline raster `data:` images.
pub const FRAME_CSP_IMG_SRC: &str = "data:";

/// CSP `font-src` value naming only the bundled frame font origin.
pub const FRAME_CSP_FONT_SRC: &str = "tessik-frame://fonts";

/// CSP `base-uri` value denying base URL overrides.
pub const FRAME_CSP_BASE_URI: &str = "'none'";

/// CSP `form-action` value denying form submissions.
pub const FRAME_CSP_FORM_ACTION: &str = "'none'";

/// Parent app CSP `frame-src` value admitting per-card loopback listeners.
pub const FRAME_PARENT_FRAME_SRC: &str = "http://127.0.0.1:*";

/// Fixed `tessik-frame://` origin serving the bundled bridge runtime.
pub const FRAME_RUNTIME_ORIGIN: &str = "tessik-frame://runtime";

/// Fixed `tessik-frame://` origin serving bundled fonts.
pub const FRAME_FONTS_ORIGIN: &str = "tessik-frame://fonts";

/// Size in bytes of the random per-card loopback path token (256-bit).
pub const FRAME_PATH_TOKEN_BYTES: usize = 32;
