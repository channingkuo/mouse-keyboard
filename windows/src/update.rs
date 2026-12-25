#[cfg(windows)]
mod client;
#[cfg(windows)]
mod install;
mod release;
mod transaction;
#[cfg(windows)]
pub use {client::*, install::entry, install::ready};

use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use std::io::{self, Read};

const MAX_INSTALLER: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Manifest {
    format: u32,
    tag: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    platform: String,
    arch: String,
    name: String,
    size: u64,
    sha256: String,
}

fn version(tag: &str) -> io::Result<Version> {
    Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(io::Error::other)
}

fn hex<const N: usize>(value: &str) -> io::Result<[u8; N]> {
    let mut decoded = [0; N];
    if value.len() != N * 2 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::other("Invalid hexadecimal value"));
    }
    let (pairs, _) = value.as_bytes().as_chunks::<2>();
    for (out, pair) in decoded.iter_mut().zip(pairs) {
        *out = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    }
    Ok(decoded)
}

fn asset(raw: &[u8], sig: &[u8], key: &[u8], tag: &str) -> io::Result<Asset> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(raw, sig)
        .map_err(|_| io::Error::other("Update manifest signature verification failed"))?;
    let manifest: Manifest = serde_json::from_slice(raw)?;
    if manifest.format != 1 || manifest.tag != tag {
        return Err(io::Error::other(
            "Update manifest version does not match the release",
        ));
    }
    let mut matches = manifest
        .assets
        .into_iter()
        .filter(|asset| asset.platform == "windows" && asset.arch == "x86_64");
    let asset = matches
        .next()
        .ok_or_else(|| io::Error::other("Windows asset missing"))?;
    if matches.next().is_some()
        || asset.name != format!("mouse-keyboard-{tag}-windows-x86_64-setup.exe")
        || !(1..=MAX_INSTALLER).contains(&asset.size)
    {
        return Err(io::Error::other("Invalid Windows update asset"));
    }
    hex::<32>(&asset.sha256)?;
    Ok(asset)
}

fn verify_file(mut reader: impl Read, asset: &Asset) -> io::Result<()> {
    let mut hasher = digest::Context::new(&digest::SHA256);
    let mut buffer = [0; 64 * 1024];
    let mut remaining = asset.size;
    while remaining > 0 {
        let capacity = remaining.min(buffer.len() as u64) as usize;
        let count = reader.read(&mut buffer[..capacity])?;
        if count == 0 {
            return Err(io::Error::other("Incomplete installer"));
        }
        hasher.update(&buffer[..count]);
        remaining -= count as u64;
    }
    if reader.read(&mut buffer[..1])? != 0 || hasher.finish().as_ref() != hex::<32>(&asset.sha256)?
    {
        return Err(io::Error::other("Installer SHA-256 verification failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn verifies_signature_asset_and_installer_bytes() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let tag = "v0.5.10";
        assert!(version(tag).unwrap() > version("0.5.9").unwrap());
        let raw = br#"{"format":1,"tag":"v0.5.10","assets":[{"platform":"windows","arch":"x86_64","name":"mouse-keyboard-v0.5.10-windows-x86_64-setup.exe","size":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]}"#;
        let signature = pair.sign(raw);
        let key = pair.public_key().as_ref();
        let installer = asset(raw, signature.as_ref(), key, tag).unwrap();
        verify_file(&b"abc"[..], &installer).unwrap();
        assert!(verify_file(&b"abd"[..], &installer).is_err());
        assert!(verify_file(&b"ab"[..], &installer).is_err());
        assert!(asset(raw, &[0; 64], key, tag).is_err());
        assert!(asset(raw, signature.as_ref(), key, "v0.5.11").is_err());
    }
}
