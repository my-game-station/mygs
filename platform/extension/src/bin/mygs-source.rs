//! `mygs-source`: offline keys and signatures for extension source indexes.
//! Keys are read only from files, never from arguments or the environment.
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use mygs_extension::sources::{certificate_text, verify};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: mygs-source keygen <private.pk8>\n       mygs-source sign <private.pk8> <index.json>\n       mygs-source certify <mygs-private.pk8> <index.json>";

fn load(path: &Path) -> Result<Ed25519KeyPair> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ed25519KeyPair::from_pkcs8(&bytes).map_err(|_| anyhow!("not an ed25519 PKCS#8 key"))
}

fn public(pair: &Ed25519KeyPair) -> String {
    STANDARD.encode(pair.public_key().as_ref())
}

/// Writes `bytes` to a new file beside `target`, then renames it over `target`.
fn replace(target: &Path, bytes: &[u8]) -> Result<()> {
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty());
    let mut temp = tempfile::NamedTempFile::new_in(dir.unwrap_or(Path::new(".")))?;
    temp.write_all(bytes)?;
    // Public files: the temp file starts 0600, so give it the usual mode.
    std::fs::set_permissions(
        temp.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )?;
    temp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

fn keygen(path: &Path) -> Result<()> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| anyhow!("key generation failed"))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    if let Err(e) = file.write_all(pkcs8.as_ref()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e.into());
    }
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| anyhow!("bad key"))?;
    println!("{}", public(&pair));
    Ok(())
}

fn sign(key: &Path, index: &Path) -> Result<()> {
    let pair = load(key)?;
    let bytes = std::fs::read(index).with_context(|| format!("cannot read {}", index.display()))?;
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| anyhow!("index is not JSON"))?;
    let url = root["url"].as_str().unwrap_or_default();
    let sig = STANDARD.encode(pair.sign(&bytes).as_ref());
    // The same check the host runs, pinned to this key: a mismatched `key` fails here.
    verify(url, &bytes, sig.as_bytes(), Some(&public(&pair)), &[])
        .map_err(|e| anyhow!("index refused: {e}"))?;
    let mut out = index.as_os_str().to_owned();
    out.push(".sig");
    replace(&PathBuf::from(out), sig.as_bytes())?;
    Ok(())
}

fn certify(key: &Path, index: &Path) -> Result<()> {
    let pair = load(key)?;
    let mut root: Value =
        serde_json::from_slice(&std::fs::read(index)?).map_err(|_| anyhow!("index is not JSON"))?;
    let (Some(name), Some(source_key)) = (root["name"].as_str(), root["key"].as_str()) else {
        bail!("index needs name and key");
    };
    let sig = pair.sign(certificate_text(name, source_key).as_bytes());
    root["certificate"] = json!({"signature": STANDARD.encode(sig.as_ref())});
    replace(index, &serde_json::to_vec_pretty(&root)?)?;
    eprintln!("certified; sign the index again");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen", key] => keygen(Path::new(key)),
        ["sign", key, index] => sign(Path::new(key), Path::new(index)),
        ["certify", key, index] => certify(Path::new(key), Path::new(index)),
        _ => Err(anyhow!(USAGE)),
    };
    if let Err(e) = result {
        eprintln!("mygs-source: {e}");
        std::process::exit(1);
    }
}
