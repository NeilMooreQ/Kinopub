//! The app's releases on GitHub (the public NeilMooreQ/Kinopub holds
//! nothing but them): the newest one, its files, and a download checked by
//! the size and the SHA-256 that GitHub reports for each file. Shared by the
//! installer and the app's quiet updates.
use std::{
    io::{Read, Write},
    path::Path,
    time::Duration,
};

/// The newest release (the API skips drafts and pre-releases).
const LATEST: &str = "https://api.github.com/repos/NeilMooreQ/Kinopub/releases/latest";
/// Files are downloaded only from under this prefix.
const DOWNLOAD_PREFIX: &str = "https://github.com/NeilMooreQ/Kinopub/releases/download/";

/// The app, its player library and the installer, as named in every release.
pub const APP: &str = "kinopub.exe";
pub const MPV: &str = "libmpv-2.dll";
pub const SETUP: &str = "KinopubSetup.exe";

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// «0.2.0» (the tag without its «v»).
    pub version: String,
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name.eq_ignore_ascii_case(name))
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .user_agent(concat!("kinopub/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// The newest release.
pub fn latest() -> Result<Release, String> {
    let mut resp = agent()
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let body = resp.body_mut().with_config().limit(1 << 20).read_to_vec().map_err(|e| e.to_string())?;
    parse(&body)
}

fn parse(json: &[u8]) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("no tag")?;
    let version = tag.trim_start_matches('v').to_string();
    parse_version(&version).ok_or("a strange version")?;
    let assets = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let url = a["browser_download_url"].as_str()?;
            // Only files that GitHub vouches for: its digest, its address.
            let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
            (url.starts_with(DOWNLOAD_PREFIX) && sha256.len() == 64).then(|| Asset {
                name: a["name"].as_str().unwrap_or_default().to_string(),
                size: a["size"].as_u64().unwrap_or(0),
                sha256,
                url: url.to_string(),
            })
        })
        .collect();
    Ok(Release { version, assets })
}

/// `1.2.3`: its numbers (a pre-release suffix is not a release).
pub fn parse_version(v: &str) -> Option<[u64; 3]> {
    let v = v.trim().trim_start_matches('v');
    if v.contains('-') {
        return None;
    }
    let mut parts = v.split('.');
    let mut n = [0u64; 3];
    for slot in &mut n {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(n)
}

/// `candidate` is a newer release than `current`.
pub fn newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Downloads `asset` to `to` (through `<to>.part`), checked; `progress`
/// gets bytes done and the whole.
pub fn download(asset: &Asset, to: &Path, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    if !asset.url.starts_with(DOWNLOAD_PREFIX) {
        return Err("not a release file".into());
    }
    let part = to.with_extension("part");
    let mut resp = agent().get(&asset.url).call().map_err(|e| e.to_string())?;
    let mut body = resp.body_mut().with_config().limit(1 << 30).reader();
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let (mut done, mut buf) = (0u64, vec![0u8; 1 << 16]);
    loop {
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hash.update(&buf[..n]);
        done += n as u64;
        progress(done, asset.size);
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    if done != asset.size || hash.hex() != asset.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{}: the file does not match the release", asset.name));
    }
    let _ = std::fs::remove_file(to);
    std::fs::rename(&part, to).map_err(|e| e.to_string())
}

/// A file's SHA-256, lowercase hex.
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let (mut hash, mut buf) = (Sha256::new(), vec![0u8; 1 << 16]);
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return Some(hash.hex());
        }
        hash.update(&buf[..n]);
    }
}

/// SHA-256 (FIPS 180-4), enough for checking downloads.
pub struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    fill: usize,
    len: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], block: [0; 64], fill: 0, len: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        while !data.is_empty() {
            let take = (64 - self.fill).min(data.len());
            self.block[self.fill..self.fill + take].copy_from_slice(&data[..take]);
            self.fill += take;
            data = &data[take..];
            if self.fill == 64 {
                let b = self.block;
                self.compress(&b);
                self.fill = 0;
            }
        }
    }

    fn compress(&mut self, b: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b2, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b2) ^ (a & c) ^ (b2 & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b2;
            b2 = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in self.h.iter_mut().zip([a, b2, c, d, e, f, g, h]) {
            *x = x.wrapping_add(y);
        }
    }

    pub fn hex(mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.fill != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(data: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(data);
        h.hex()
    }

    #[test]
    fn sha256_known_values() {
        assert_eq!(sha(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha(&[b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        // Fed in pieces across block edges.
        let mut h = Sha256::new();
        for chunk in b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".chunks(7) {
            h.update(chunk);
        }
        assert_eq!(h.hex(), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn versions() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("v1.0.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.2.0-beta", "0.1.0"));
        assert!(!newer("x", "0.1.0"));
    }

    #[test]
    fn releases_parse_and_keep_only_vouched_files() {
        let json = br#"{"tag_name":"v0.2.0","assets":[
            {"name":"kinopub.exe","size":5,"digest":"sha256:AB00000000000000000000000000000000000000000000000000000000000000","browser_download_url":"https://github.com/NeilMooreQ/Kinopub/releases/download/v0.2.0/kinopub.exe"},
            {"name":"evil.exe","size":5,"digest":"sha256:ab00000000000000000000000000000000000000000000000000000000000000","browser_download_url":"https://example.com/evil.exe"},
            {"name":"nodigest.exe","size":5,"browser_download_url":"https://github.com/NeilMooreQ/Kinopub/releases/download/v0.2.0/nodigest.exe"}]}"#;
        let r = parse(json).unwrap();
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.assets.len(), 1);
        assert!(r.asset("KINOPUB.EXE").unwrap().sha256.starts_with("ab00"));
    }
}
