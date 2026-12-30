//! Prepares signed releases of Plikret. Used by the maintainer and by the
//! release workflow, never installed together with the program.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::Parser;
use plikret_net::update::{DESCRIPTION, Package, Release, SIGNATURE, signed};
use semver::Version;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

/// Variable with the private key, so that it never appears among arguments.
const KEY: &str = "PLIKRET_SIGNING_KEY";

#[derive(Parser)]
#[command(about = "Prepares signed releases of Plikret")]
enum Task {
    /// Creates a key pair. The private key must be kept outside the repository.
    Keygen {
        /// New file for the private key.
        private: PathBuf,
    },
    /// Packs the files of the program.
    Pack {
        out: PathBuf,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Collects the licences of all libraries built into the program.
    Licences {
        out: PathBuf,
        /// Licences of fonts and pictures.
        #[arg(long)]
        extra: Vec<PathBuf>,
    },
    /// Describes packages and signs the description.
    Sign {
        #[arg(long)]
        version: Version,
        /// Directory that contains the packages and receives the description.
        #[arg(long)]
        dir: PathBuf,
        /// Package in the form `platform=file`.
        #[arg(long = "package", required = true)]
        packages: Vec<String>,
        /// Description of changes in the form `language=file`.
        #[arg(long)]
        notes: Vec<String>,
        /// File with the private key, used when the variable is not set.
        #[arg(long)]
        key: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Task::parse() {
        Task::Keygen { private } => keygen(&private),
        Task::Pack { out, files } => pack(&out, &files),
        Task::Licences { out, extra } => licences(&out, &extra),
        Task::Sign { version, dir, packages, notes, key } => {
            sign(version, &dir, &packages, &notes, &secret(key.as_deref())?)
        }
    }
}

fn keygen(private: &Path) -> Result<()> {
    ensure!(!private.exists(), "{} already exists", private.display());
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?;
    let pair = Ed25519KeyPair::from_pkcs8(document.as_ref())?;
    fs::write(private, STANDARD.encode(document.as_ref()))?;
    println!("{}", hex::encode(pair.public_key().as_ref()));
    Ok(())
}

fn pack(out: &Path, files: &[PathBuf]) -> Result<()> {
    let mut archive = zip::ZipWriter::new(fs::File::create(out)?);
    for file in files {
        let name = file.file_name().and_then(|n| n.to_str()).context("a file needs a name")?;
        archive.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated))?;
        archive.write_all(&fs::read(file).with_context(|| file.display().to_string())?)?;
    }
    archive.finish()?;
    Ok(())
}

fn cargo(arguments: &[&str]) -> Result<String> {
    let program = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = std::process::Command::new(program).args(arguments).output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8(output.stdout)?)
}

/// Texts of licences lie next to the sources of every library.
fn texts(dir: &Path) -> Result<Vec<String>> {
    let mut files: Vec<_> = fs::read_dir(dir)?.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.is_file()).collect();
    files.sort();
    let named = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
        ["LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"].iter().any(|n| name.starts_with(n))
    };
    let read = |p: &PathBuf| String::from_utf8_lossy(&fs::read(p).unwrap_or_default()).replace("\r\n", "\n");
    Ok(files.iter().filter(|p| named(p)).map(|p| read(p).trim().to_owned()).filter(|t| !t.is_empty()).collect())
}

fn licences(out: &Path, extra: &[PathBuf]) -> Result<()> {
    let tree = ["-p", "plikret-app", "-p", "plikret-cli", "-e", "normal", "--prefix", "none", "-f", "{p}"];
    let used = cargo(&[&["tree", "--locked"], &tree[..]].concat())?;
    let used: std::collections::BTreeSet<_> = used
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            Some((words.next()?.to_owned(), words.next()?.trim_start_matches('v').to_owned()))
        })
        .collect();
    let metadata: serde_json::Value =
        serde_json::from_str(&cargo(&["metadata", "--format-version", "1", "--locked"])?)?;
    // Many libraries share one text, which is printed once.
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    for package in metadata["packages"].as_array().context("no packages")? {
        let text = |key: &str| package[key].as_str().unwrap_or_default().to_owned();
        let (name, version) = (text("name"), text("version"));
        if name.starts_with("plikret") || !used.contains(&(name.clone(), version.clone())) {
            continue;
        }
        let licence = text("license");
        let manifest = PathBuf::from(text("manifest_path"));
        let mut found = texts(manifest.parent().context("no directory")?)?;
        if found.is_empty() {
            found.push(format!("Licence: {licence}\n{}", text("repository")));
        }
        for body in found {
            groups.entry(body).or_default().push(format!("{name} {version} ({licence})"));
        }
    }
    let mut result = String::from("Plikret contains the following work of other authors.\n");
    let line = "=".repeat(78);
    for file in extra {
        let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or_default().trim_end_matches("-LICENSE");
        result += &format!("\n{line}\n{name}\n{line}\n\n{}\n", fs::read_to_string(file)?.trim());
    }
    for (body, names) in groups {
        result += &format!("\n{line}\n{}\n{line}\n\n{body}\n", names.join("\n"));
    }
    fs::write(out, result)?;
    Ok(())
}

fn secret(file: Option<&Path>) -> Result<Ed25519KeyPair> {
    let text = match (std::env::var(KEY), file) {
        (Ok(text), _) if !text.trim().is_empty() => text,
        (_, Some(file)) => fs::read_to_string(file)?,
        _ => bail!("set {KEY} or pass --key"),
    };
    Ok(Ed25519KeyPair::from_pkcs8(&STANDARD.decode(text.trim())?)?)
}

fn pairs(items: &[String]) -> Result<BTreeMap<String, String>> {
    let split = |i: &String| i.split_once('=').map(|(a, b)| (a.to_owned(), b.to_owned()));
    items.iter().map(|i| split(i).with_context(|| format!("expected name=file: {i}"))).collect()
}

fn sign(version: Version, dir: &Path, packages: &[String], notes: &[String], key: &Ed25519KeyPair) -> Result<()> {
    let mut release =
        Release { version, published: chrono::Utc::now(), notes: BTreeMap::new(), packages: BTreeMap::new() };
    for (platform, file) in pairs(packages)? {
        let bytes = fs::read(dir.join(&file)).with_context(|| file.clone())?;
        let sha256 = hex::encode(Sha256::digest(&bytes));
        release.packages.insert(platform, Package { file, size: bytes.len() as u64, sha256 });
    }
    for (language, file) in pairs(notes)? {
        release.notes.insert(language, fs::read_to_string(&file).with_context(|| file.clone())?.trim().to_owned());
    }
    let description = serde_json::to_vec_pretty(&release)?;
    fs::write(dir.join(DESCRIPTION), &description)?;
    fs::write(dir.join(SIGNATURE), hex::encode(key.sign(&signed(&description))))?;
    println!("{} {}", release.version, dir.join(DESCRIPTION).display());
    Ok(())
}
