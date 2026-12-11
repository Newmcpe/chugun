use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path};
use std::str::FromStr;
use std::time::SystemTime;

use kiln_store::ContentKey;

use crate::depinfo::expand_template;
use crate::digest::Digest;
use crate::error::{Context, Error, Result};
use crate::record::{Output, Record, Verifier};
use crate::session::Session;

/// Looks for a record whose reads hold and delivers its outputs.
/// Returns the exit code to use, or `None` for a miss.
///
/// # Errors
/// Returns an error when delivery fails part way. The caller then runs plain rustc,
/// which overwrites any partial output.
pub fn try_hit(s: &Session<'_>, k1: &Digest) -> Result<Option<i32>> {
    let verifier = Verifier {
        roots: s.roots,
        cache: &s.services.digests,
        env_hasher: &s.services.env_hasher,
        cargo_home: s.cargo_home,
    };
    let expected: BTreeSet<String> = s.unit.output_names().into_iter().map(|(_, n)| n).collect();
    for record in s.services.actions.candidates(k1) {
        let names: BTreeSet<String> = record.outputs.iter().map(|o| o.name.clone()).collect();
        if names != expected || !verifier.holds(&record.reads) || !blobs_present(s, &record) {
            continue;
        }
        deliver(s, &record)?;
        return Ok(Some(record.exit));
    }
    Ok(None)
}

fn blobs_present(s: &Session<'_>, record: &Record) -> bool {
    let keys = record
        .outputs
        .iter()
        .map(|o| Some(o.blob.as_str()))
        .chain([record.stdout_blob.as_deref(), record.stderr_blob.as_deref()])
        .flatten();
    keys.into_iter()
        .all(|k| ContentKey::from_str(k).is_ok_and(|k| s.services.store.contains(&k)))
}

fn deliver(s: &Session<'_>, record: &Record) -> Result<()> {
    for output in &record.outputs {
        place(s, output)?;
    }
    replay(s, record.stdout_blob.as_deref(), &mut std::io::stdout())?;
    replay(s, record.stderr_blob.as_deref(), &mut std::io::stderr())
}

fn place(s: &Session<'_>, output: &Output) -> Result<()> {
    let mut parts = Path::new(&output.name).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(Error::new("output name is not a plain file name"));
    }
    let dest = s.out_dir.join(&output.name);
    let key = ContentKey::from_str(&output.blob).map_err(|e| Error::new(e.to_string()))?;
    if output.template {
        let template = s.services.store.read(&key)?;
        let env = |name: &str| std::env::var_os(name);
        let text = expand_template(&template, s.roots, &env)
            .ok_or_else(|| Error::new("dep-info template does not expand"))?;
        write_fresh(&dest, &text)?;
    } else {
        s.services.store.materialize(&key, &dest)?;
    }
    touch(&dest)
}

fn write_fresh(dest: &Path, bytes: &[u8]) -> Result<()> {
    let _ = fs::remove_file(dest);
    fs::write(dest, bytes).context(dest.display())?;
    Ok(())
}

/// Cargo compares mtimes of outputs with its own stamps, so a delivered file gets the current time.
fn touch(dest: &Path) -> Result<()> {
    let file = File::options()
        .write(true)
        .open(dest)
        .context(dest.display())?;
    file.set_modified(SystemTime::now()).context(dest.display())
}

fn replay(s: &Session<'_>, blob: Option<&str>, to: &mut impl Write) -> Result<()> {
    let Some(blob) = blob else {
        return Ok(());
    };
    let key = ContentKey::from_str(blob).map_err(|e| Error::new(e.to_string()))?;
    let text = s.services.store.read(&key)?;
    let text = s
        .roots
        .expand_bytes(&text)
        .ok_or_else(|| Error::new("captured output does not expand"))?;
    to.write_all(&text)?;
    to.flush()?;
    Ok(())
}
