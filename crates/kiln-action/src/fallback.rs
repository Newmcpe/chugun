use std::fmt;
use std::path::PathBuf;

use crate::error::Error;

/// Why the wrapper runs plain rustc. Every fallback has one reason, which the log and the
/// counters record.
#[derive(Debug)]
pub enum Fallback {
    CacheDisabled(Policy),
    Internal(Error),
}

/// A decision of policy. The build is fine, and kiln does not cache this call.
#[derive(Debug)]
pub enum Policy {
    Unsupported(Unsupported),
    NestedWrapper,
    LoaderEnvironment(String),
    TargetNameViaSearchPath,
    ManifestDirMissing,
    ProcMacroOnStable(PathBuf),
    ProcMacroNotAllowlisted { dylib: PathBuf, why: String },
}

#[derive(Debug)]
pub enum Unsupported {
    Flag(String),
    ZFlag(String),
    CodegenOption(String),
    StdinInput,
    InputCount(usize),
    NonUtf8Argument,
    MissingFlagValue(String),
    CrateType(Vec<String>),
    EmitKind(String),
    NoDepInfo,
    StaticNativeLibrary,
    NoCrateName,
    NoOutDir,
}

impl Fallback {
    /// Stable name for counters.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::CacheDisabled(p) => format!("policy:{}", p.key()),
            Self::Internal(e) => format!("internal:{}", e.stage().name()),
        }
    }

    #[must_use]
    pub fn is_internal(&self) -> bool {
        matches!(self, Self::Internal(_))
    }
}

impl Policy {
    fn key(&self) -> String {
        match self {
            Self::Unsupported(u) => format!("unsupported-{}", u.key()),
            Self::NestedWrapper => "nested-wrapper".into(),
            Self::LoaderEnvironment(_) => "loader-environment".into(),
            Self::TargetNameViaSearchPath => "target-name-via-search-path".into(),
            Self::ManifestDirMissing => "manifest-dir-missing".into(),
            Self::ProcMacroOnStable(_) => "proc-macro-on-stable".into(),
            Self::ProcMacroNotAllowlisted { .. } => "proc-macro-not-allowlisted".into(),
        }
    }
}

impl Unsupported {
    fn key(&self) -> &'static str {
        match self {
            Self::Flag(_) => "flag",
            Self::ZFlag(_) => "z-flag",
            Self::CodegenOption(_) => "codegen-option",
            Self::StdinInput => "stdin",
            Self::InputCount(_) => "input-count",
            Self::NonUtf8Argument => "non-utf8",
            Self::MissingFlagValue(_) => "missing-value",
            Self::CrateType(_) => "crate-type",
            Self::EmitKind(_) => "emit",
            Self::NoDepInfo => "no-dep-info",
            Self::StaticNativeLibrary => "static-native-library",
            Self::NoCrateName => "no-crate-name",
            Self::NoOutDir => "no-out-dir",
        }
    }
}

impl fmt::Display for Fallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CacheDisabled(p) => p.fmt(f),
            Self::Internal(e) => e.fmt(f),
        }
    }
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(u) => u.fmt(f),
            Self::NestedWrapper => f.write_str("nested wrapper"),
            Self::LoaderEnvironment(name) => write!(f, "loader environment variable {name}"),
            Self::TargetNameViaSearchPath => {
                f.write_str("target name may resolve through RUST_TARGET_PATH")
            }
            Self::ManifestDirMissing => {
                f.write_str("manifest reader macro without CARGO_MANIFEST_DIR")
            }
            Self::ProcMacroOnStable(p) => write!(
                f,
                "proc-macro dylib {} in the closure on a stable toolchain",
                p.display()
            ),
            Self::ProcMacroNotAllowlisted { dylib, why } => {
                write!(
                    f,
                    "proc macro {} is not on the allowlist: {why}",
                    dylib.display()
                )
            }
        }
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Flag(flag) => write!(f, "unsupported flag {flag}"),
            Self::ZFlag(name) => write!(f, "unsupported -Z {name}"),
            Self::CodegenOption(name) => write!(f, "unsupported -C {name}"),
            Self::StdinInput => f.write_str("stdin input"),
            Self::InputCount(n) => write!(f, "{n} inputs"),
            Self::NonUtf8Argument => f.write_str("non-UTF-8 argument"),
            Self::MissingFlagValue(flag) => write!(f, "flag {flag} has no value"),
            Self::CrateType(types) => write!(f, "crate type {types:?}"),
            Self::EmitKind(kind) => write!(f, "emit {kind}"),
            Self::NoDepInfo => f.write_str("no dep-info output"),
            Self::StaticNativeLibrary => f.write_str("static native library"),
            Self::NoCrateName => f.write_str("no crate name"),
            Self::NoOutDir => f.write_str("no --out-dir"),
        }
    }
}
