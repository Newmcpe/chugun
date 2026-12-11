use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// One option in normalized form: `--flag value`, `-Cvalue` and `-C value` all become the same pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opt {
    pub flag: String,
    pub value: Option<OsString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extern {
    pub prefix: String,
    pub name: String,
    pub path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkDir {
    pub kind: Option<String>,
    pub path: PathBuf,
}

impl LinkDir {
    #[must_use]
    pub fn is_rust_search_dir(&self) -> bool {
        matches!(
            self.kind.as_deref(),
            None | Some("dependency" | "crate" | "all")
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Emit {
    Link,
    Metadata,
    DepInfo,
}

#[derive(Clone, Debug)]
pub struct Unit {
    pub opts: Vec<Opt>,
    pub input: PathBuf,
    pub crate_name: String,
    pub extra_filename: String,
    pub out_dir: PathBuf,
    pub emit: Vec<Emit>,
    pub externs: Vec<Extern>,
    pub link_dirs: Vec<LinkDir>,
    pub target: Option<String>,
}

const VALUE_LONG: &[&str] = &[
    "--crate-name",
    "--edition",
    "--error-format",
    "--json",
    "--crate-type",
    "--emit",
    "--check-cfg",
    "--cfg",
    "--out-dir",
    "--extern",
    "--target",
    "--cap-lints",
    "--force-warn",
    "--diagnostic-width",
    "--color",
    "--sysroot",
    "--remap-path-prefix",
    "--remap-path-scope",
];

const VALUE_SHORT: &[&str] = &["-C", "-L", "-l", "-A", "-W", "-D", "-F", "-Z"];
const BARE: &[&str] = &["-O", "-g"];

const SAFE_Z: &[&str] = &[
    "unstable-options",
    "macro-backtrace",
    "binary-dep-depinfo",
    "threads",
    "checksum-hash-algorithm",
    "embed-metadata",
];

/// Classifies one rustc command line. `Err` holds the passthrough reason.
///
/// # Errors
/// Returns the reason when the invocation is not a cacheable library compile.
pub fn classify(args: &[OsString]) -> Result<Unit, String> {
    let (opts, inputs) = parse(args)?;
    let [input] = inputs.as_slice() else {
        return Err("not exactly one input".into());
    };
    let mut unit = Unit {
        opts,
        input: PathBuf::from(input),
        crate_name: String::new(),
        extra_filename: String::new(),
        out_dir: PathBuf::new(),
        emit: Vec::new(),
        externs: Vec::new(),
        link_dirs: Vec::new(),
        target: None,
    };
    let mut crate_types = Vec::new();
    let mut has_static_lib = false;
    let mut out_dir = None;
    for opt in &unit.opts.clone() {
        let value = opt.value.as_deref().and_then(OsStr::to_str);
        match (opt.flag.as_str(), value) {
            ("--crate-name", Some(v)) => v.clone_into(&mut unit.crate_name),
            ("--crate-type", Some(v)) => crate_types.push(v.to_owned()),
            ("--out-dir", _) => out_dir = opt.value.clone().map(PathBuf::from),
            ("--target", Some(v)) => unit.target = Some(v.to_owned()),
            ("--emit", Some(v)) => unit.emit.extend(parse_emit(v)?),
            ("--extern", Some(v)) => unit.externs.push(Extern::parse(v)),
            ("-L", Some(v)) => unit.link_dirs.push(parse_link_dir(v)),
            ("-l", Some(v)) => has_static_lib |= v.contains("static"),
            ("-C", Some(v)) => check_codegen(v, &mut unit)?,
            ("-Z", Some(v)) => check_z(v)?,
            (_, None) if opt.flag == "-L" || opt.flag == "--extern" => {
                return Err("non-UTF-8 path in argv".into());
            }
            _ => {}
        }
    }
    if has_static_lib {
        return Err("static native library".into());
    }
    if unit.crate_name.is_empty() {
        return Err("no crate name".into());
    }
    if crate_types.is_empty() || crate_types.iter().any(|t| t != "lib" && t != "rlib") {
        return Err(format!("crate type {crate_types:?}"));
    }
    if !unit.emit.contains(&Emit::DepInfo) {
        return Err("no dep-info output".into());
    }
    unit.out_dir = out_dir.ok_or("no --out-dir")?;
    Ok(unit)
}

type Parsed = (Vec<Opt>, Vec<OsString>);

fn parse(args: &[OsString]) -> Result<Parsed, String> {
    let mut opts = Vec::new();
    let mut inputs = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            return Err("non-UTF-8 argument".into());
        };
        if !text.starts_with('-') || text == "-" {
            if text == "-" {
                return Err("stdin input".into());
            }
            inputs.push(arg.clone());
            continue;
        }
        let (flag, inline) = split_flag(text);
        let takes_value = VALUE_LONG.contains(&flag) || VALUE_SHORT.contains(&flag);
        if !takes_value && !BARE.contains(&flag) {
            return Err(format!("unsupported flag {flag}"));
        }
        let value = if !takes_value {
            None
        } else if let Some(v) = inline {
            Some(OsString::from(v))
        } else {
            Some(
                iter.next()
                    .ok_or_else(|| format!("flag {flag} has no value"))?
                    .clone(),
            )
        };
        opts.push(Opt {
            flag: flag.to_owned(),
            value,
        });
    }
    Ok((opts, inputs))
}

fn split_flag(text: &str) -> (&str, Option<&str>) {
    if text.starts_with("--") {
        return match text.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (text, None),
        };
    }
    let head = &text[..2.min(text.len())];
    if text.len() > 2 && VALUE_SHORT.contains(&head) {
        return (
            head,
            Some(text[2..].strip_prefix('=').unwrap_or(&text[2..])),
        );
    }
    (text, None)
}

fn parse_emit(value: &str) -> Result<Vec<Emit>, String> {
    value
        .split(',')
        .map(|kind| match kind {
            "link" => Ok(Emit::Link),
            "metadata" => Ok(Emit::Metadata),
            "dep-info" => Ok(Emit::DepInfo),
            other => Err(format!("emit {other}")),
        })
        .collect()
}

impl Extern {
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let (spec, path) = match value.split_once('=') {
            Some((spec, path)) => (spec, Some(PathBuf::from(path))),
            None => (value, None),
        };
        let (prefix, name) = match spec.rsplit_once(':') {
            Some((prefix, name)) => (format!("{prefix}:"), name),
            None => (String::new(), spec),
        };
        Self {
            prefix,
            name: name.to_owned(),
            path,
        }
    }

    #[must_use]
    pub fn parse_os(value: &OsStr) -> Self {
        Self::parse(&value.to_string_lossy())
    }
}

fn parse_link_dir(value: &str) -> LinkDir {
    const KINDS: [&str; 5] = ["dependency", "native", "crate", "framework", "all"];
    match value.split_once('=') {
        Some((kind, path)) if KINDS.contains(&kind) => LinkDir {
            kind: Some(kind.to_owned()),
            path: PathBuf::from(path),
        },
        _ => LinkDir {
            kind: None,
            path: PathBuf::from(value),
        },
    }
}

fn check_codegen(value: &str, unit: &mut Unit) -> Result<(), String> {
    let (name, setting) = value.split_once('=').unwrap_or((value, ""));
    match name {
        "extra-filename" => setting.clone_into(&mut unit.extra_filename),
        "incremental"
        | "save-temps"
        | "linker-plugin-lto"
        | "profile-generate"
        | "profile-use"
        | "instrument-coverage" => return Err(format!("-C {name}")),
        "lto" if !matches!(setting, "off" | "no" | "false") => return Err("-C lto".into()),
        "target-cpu" if setting == "native" => return Err("-C target-cpu=native".into()),
        _ => {}
    }
    Ok(())
}

fn check_z(value: &str) -> Result<(), String> {
    let name = value.split_once('=').map_or(value, |(n, _)| n);
    if SAFE_Z.contains(&name) {
        Ok(())
    } else {
        Err(format!("-Z {name}"))
    }
}

impl Unit {
    #[must_use]
    pub fn output_names(&self) -> Vec<(Emit, String)> {
        let stem = format!("{}{}", self.crate_name, self.extra_filename);
        self.emit
            .iter()
            .map(|e| {
                let name = match e {
                    Emit::Link => format!("lib{stem}.rlib"),
                    Emit::Metadata => format!("lib{stem}.rmeta"),
                    Emit::DepInfo => format!("{stem}.d"),
                };
                (*e, name)
            })
            .collect()
    }
}
