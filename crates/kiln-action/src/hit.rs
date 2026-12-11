use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path};
use std::time::SystemTime;

use crate::digest::{Digest, K1};
use crate::error::{AtStage, Context, Error, Result, Stage};
use crate::record::{Form, Output, Record, SpecId, Verifier};
use crate::roots::Roots;
use crate::services::Services;

/// Everything a lookup needs. The tool supplies the output names it expects, how to
/// recompute derived reads, and how to finish template outputs.
pub struct Lookup<'a> {
    pub services: &'a Services,
    pub roots: &'a Roots,
    pub out_dir: &'a Path,
    pub expected: &'a BTreeSet<String>,
    pub derived: &'a dyn Fn(&SpecId) -> Option<Digest>,
    pub finish_template: &'a dyn Fn(&[u8]) -> Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Hit,
    Miss,
}

/// Looks for a record whose reads hold and delivers its outputs.
///
/// # Errors
/// Returns an error when delivery fails part way. The caller then runs the plain tool,
/// which overwrites any partial output.
pub fn try_hit(l: &Lookup<'_>, k1: &K1) -> Result<Probe> {
    let verifier = Verifier {
        roots: l.roots,
        cache: &l.services.digests,
        env_hasher: &l.services.env_hasher,
        derived: l.derived,
    };
    for record in l.services.actions.candidates(k1) {
        let names: BTreeSet<String> = record.outputs.iter().map(|o| o.name.clone()).collect();
        if names != *l.expected || !verifier.holds(&record.reads) || !blobs_present(l, &record) {
            continue;
        }
        deliver(l, &record).at(Stage::Deliver)?;
        return Ok(Probe::Hit);
    }
    Ok(Probe::Miss)
}

fn blobs_present(l: &Lookup<'_>, record: &Record) -> bool {
    record
        .outputs
        .iter()
        .map(|o| &o.blob)
        .chain(record.stdout_blob.iter())
        .chain(record.stderr_blob.iter())
        .all(|b| l.services.store.contains(&b.0))
}

fn deliver(l: &Lookup<'_>, record: &Record) -> Result<()> {
    for output in &record.outputs {
        place(l, output)?;
    }
    replay(l, record.stdout_blob.as_ref(), &mut std::io::stdout())?;
    replay(l, record.stderr_blob.as_ref(), &mut std::io::stderr())
}

fn place(l: &Lookup<'_>, output: &Output) -> Result<()> {
    let mut parts = Path::new(&output.name).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(Error::new("output name is not a plain file name"));
    }
    let dest = l.out_dir.join(&output.name);
    match output.form {
        Form::File => l.services.store.materialize(&output.blob.0, &dest)?,
        Form::Template => {
            let template = l.services.store.read(&output.blob.0)?;
            let text = (l.finish_template)(&template)
                .ok_or_else(|| Error::new("template does not expand"))?;
            let _ = fs::remove_file(&dest);
            fs::write(&dest, text).context(dest.display())?;
        }
    }
    touch(&dest)
}

/// Build tools compare mtimes of outputs with their own stamps, so a delivered file gets the current time.
fn touch(dest: &Path) -> Result<()> {
    let file = File::options()
        .write(true)
        .open(dest)
        .context(dest.display())?;
    file.set_modified(SystemTime::now()).context(dest.display())
}

fn replay(
    l: &Lookup<'_>,
    blob: Option<&crate::record::BlobKey>,
    to: &mut impl Write,
) -> Result<()> {
    let Some(blob) = blob else {
        return Ok(());
    };
    let text = l.services.store.read(&blob.0)?;
    let text = l
        .roots
        .expand_bytes(&text)
        .ok_or_else(|| Error::new("captured output does not expand"))?;
    to.write_all(&text)?;
    to.flush()?;
    Ok(())
}
