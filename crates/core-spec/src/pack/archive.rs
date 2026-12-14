//! Bounded reader and deterministic writer for the `.anvilpack` tar.gz container.
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use tar::EntryType;

use super::manifest::check_rel_path;
use super::{PackError, PackResult};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 2_000,
            max_entry_bytes: 8 * 1024 * 1024,
            max_total_bytes: 128 * 1024 * 1024,
        }
    }
}

/// The parts of a pack: the manifest and signature as shipped, and the payload under `files/`
/// keyed by its path relative to `files/`.
#[derive(Debug, Default, Clone)]
pub struct PackArchive {
    pub manifest: Option<Vec<u8>>,
    pub signature: Option<Vec<u8>>,
    pub files: BTreeMap<String, Vec<u8>>,
}

fn invalid(msg: impl Into<String>) -> PackError {
    PackError::Invalid(msg.into())
}

/// Stops the decompressed stream at `limit` bytes and remembers that it did.
struct Capped<R> {
    inner: R,
    left: u64,
    hit: bool,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // One more byte proves the stream is longer than the cap.
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                self.hit = true;
                return Err(io::Error::other("decompressed size cap"));
            }
            return Ok(0);
        }
        let n = buf.len().min(self.left as usize);
        let got = self.inner.read(&mut buf[..n])?;
        self.left -= got as u64;
        Ok(got)
    }
}

/// Reads and checks every entry; nothing is written anywhere.
pub fn read_archive(bytes: &[u8], limits: &Limits) -> PackResult<PackArchive> {
    let capped = Capped {
        inner: GzDecoder::new(bytes),
        left: limits.max_total_bytes + 64 * 1024,
        hit: false,
    };
    let mut ar = tar::Archive::new(capped);
    let res = collect(&mut ar, limits);
    let hit = ar.into_inner().hit;
    match res {
        Err(_) if hit => Err(invalid("pack too large")),
        other => other,
    }
}

fn collect<R: Read>(ar: &mut tar::Archive<R>, limits: &Limits) -> PackResult<PackArchive> {
    let mut out = PackArchive::default();
    let mut seen = HashSet::new();
    let mut folded = HashSet::new();
    let (mut count, mut total) = (0usize, 0u64);
    let entries = ar
        .entries()
        .map_err(|e| invalid(format!("unreadable archive: {e}")))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| invalid(format!("unreadable archive: {e}")))?;
        let kind = entry.header().entry_type();
        match kind {
            EntryType::Directory => continue,
            EntryType::Regular => {}
            EntryType::XGlobalHeader => return Err(invalid("pax global header is not allowed")),
            other => return Err(invalid(format!("entry type {other:?} is not allowed"))),
        }
        count += 1;
        if count > limits.max_entries {
            return Err(invalid("pack too large: too many entries"));
        }
        let raw = entry.path_bytes().into_owned();
        let path = String::from_utf8(raw).map_err(|_| invalid("entry path is not UTF-8"))?;
        check_rel_path(&path)?;
        if !seen.insert(path.clone()) {
            return Err(invalid(format!("repeated path '{path}'")));
        }
        if !folded.insert(path.to_lowercase()) {
            return Err(invalid(format!("case-folding duplicate path '{path}'")));
        }
        let size = entry.header().size().map_err(|e| invalid(e.to_string()))?;
        if size > limits.max_entry_bytes {
            return Err(invalid(format!(
                "pack too large: '{path}' is over the entry limit"
            )));
        }
        total += size;
        if total > limits.max_total_bytes {
            return Err(invalid("pack too large: uncompressed size"));
        }
        let mut data = Vec::with_capacity(size as usize);
        entry
            .by_ref()
            .take(size + 1)
            .read_to_end(&mut data)
            .map_err(|e| invalid(format!("unreadable archive: {e}")))?;
        let first = path.split('/').next().unwrap_or("");
        match (first, path.as_str()) {
            (_, "pack.toml") => out.manifest = Some(data),
            (_, "pack.sig") => out.signature = Some(data),
            ("files", p) if p.len() > "files/".len() => {
                out.files.insert(p["files/".len()..].to_string(), data);
            }
            _ => return Err(invalid(format!("unexpected top-level entry '{path}'"))),
        }
    }
    Ok(out)
}

/// Deterministic output: entries sorted by path, fixed mode, owner and mtime, gzip header
/// without a timestamp.
pub fn write_archive(
    manifest: &[u8],
    signature: &[u8],
    files: &BTreeMap<String, Vec<u8>>,
) -> PackResult<Vec<u8>> {
    let gz = GzEncoder::new(Vec::new(), Compression::new(6));
    let mut tar = tar::Builder::new(gz);
    let mut all: BTreeMap<String, &[u8]> = BTreeMap::new();
    all.insert("pack.sig".into(), signature);
    all.insert("pack.toml".into(), manifest);
    for (p, d) in files {
        all.insert(format!("files/{p}"), d);
    }
    for (path, data) in all {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        h.set_entry_type(EntryType::Regular);
        tar.append_data(&mut h, &path, data)?;
    }
    let gz = tar.into_inner()?;
    Ok(gz.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gz(build: impl FnOnce(&mut tar::Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        build(&mut b);
        b.into_inner().unwrap().finish().unwrap()
    }

    fn add(b: &mut tar::Builder<GzEncoder<Vec<u8>>>, path: &str, data: &[u8]) {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(EntryType::Regular);
        b.append_data(&mut h, path, data).unwrap();
    }

    fn read(bytes: &[u8]) -> PackResult<PackArchive> {
        read_archive(bytes, &Limits::default())
    }

    fn err(bytes: &[u8]) -> String {
        read(bytes).unwrap_err().to_string()
    }

    #[test]
    fn writer_output_re_reads_sorted_and_deterministic() {
        let files: BTreeMap<String, Vec<u8>> = [
            ("skills/b/SKILL.md".to_string(), b"b".to_vec()),
            ("AGENTS.md".to_string(), b"a".to_vec()),
        ]
        .into();
        let one = write_archive(b"m", b"s", &files).unwrap();
        let two = write_archive(b"m", b"s", &files).unwrap();
        assert_eq!(one, two);
        let ar = read(&one).unwrap();
        assert_eq!(ar.manifest.as_deref(), Some(&b"m"[..]));
        assert_eq!(ar.signature.as_deref(), Some(&b"s"[..]));
        assert_eq!(ar.files, files);
        let mut names = Vec::new();
        let mut t = tar::Archive::new(GzDecoder::new(&one[..]));
        for e in t.entries().unwrap() {
            names.push(e.unwrap().path().unwrap().to_string_lossy().into_owned());
        }
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn long_paths_survive_a_round_trip() {
        let long = format!(".kiro/specs/{}/tasks.md", "d".repeat(150));
        let files: BTreeMap<String, Vec<u8>> = [(long.clone(), b"x".to_vec())].into();
        let bytes = write_archive(b"m", b"s", &files).unwrap();
        assert!(read(&bytes).unwrap().files.contains_key(&long));
    }

    #[test]
    fn a_bomb_is_rejected_without_holding_it_in_memory() {
        let bytes = gz(|b| {
            let chunk = vec![0u8; 8 * 1024 * 1024];
            for i in 0..17 {
                add(b, &format!("files/big{i}.bin"), &chunk);
            }
        });
        assert!(bytes.len() < 1024 * 1024);
        assert!(err(&bytes).contains("too large"));
        let one_huge = gz(|b| add(b, "files/huge", &vec![0u8; 9 * 1024 * 1024]));
        assert!(err(&one_huge).contains("too large"));
    }

    #[test]
    fn non_regular_entries_are_rejected() {
        for ty in [
            EntryType::Symlink,
            EntryType::Link,
            EntryType::Char,
            EntryType::Block,
            EntryType::Fifo,
        ] {
            let bytes = gz(|b| {
                let mut h = tar::Header::new_gnu();
                h.set_size(0);
                h.set_entry_type(ty);
                if matches!(ty, EntryType::Symlink | EntryType::Link) {
                    h.set_link_name("/etc/passwd").unwrap();
                }
                b.append_data(&mut h, "files/x", &[][..]).unwrap();
            });
            assert!(err(&bytes).contains("not allowed"), "{ty:?}");
        }
    }

    #[test]
    fn repeated_and_case_folded_paths_are_rejected() {
        let dup = gz(|b| {
            add(b, "files/a.md", b"1");
            add(b, "files/a.md", b"2");
        });
        assert!(err(&dup).contains("repeated"));
        let fold = gz(|b| {
            add(b, "files/A.md", b"1");
            add(b, "files/a.md", b"2");
        });
        assert!(err(&fold).contains("case-folding"));
    }

    #[test]
    fn unexpected_top_level_names_are_rejected() {
        for p in ["evil/x", "pack.toml.bak", "pack.toml/x", "files", "readme"] {
            let bytes = gz(|b| add(b, p, b"x"));
            assert!(err(&bytes).contains("unexpected top-level"), "{p}");
        }
    }

    #[test]
    fn unsafe_entry_paths_are_rejected() {
        let bytes = gz(|b| {
            let mut h = tar::Header::new_gnu();
            let name = b"files/ok/../../x";
            h.as_old_mut().name[..name.len()].copy_from_slice(name);
            h.set_size(1);
            h.set_mode(0o644);
            h.set_entry_type(EntryType::Regular);
            h.set_cksum();
            b.append(&h, &b"x"[..]).unwrap();
        });
        assert!(err(&bytes).contains("unsafe path"));
    }

    #[test]
    fn pax_global_header_is_rejected() {
        let bytes = gz(|b| {
            let mut h = tar::Header::new_ustar();
            h.set_entry_type(EntryType::XGlobalHeader);
            let data = b"21 comment=hello\n";
            h.set_size(data.len() as u64);
            h.set_path("pax_global_header").unwrap();
            h.set_cksum();
            b.append(&h, &data[..]).unwrap();
            add(b, "pack.toml", b"m");
        });
        assert!(err(&bytes).contains("pax global header"));
    }

    #[test]
    fn pax_extended_path_overrides_are_accepted() {
        let long = format!("files/{}", "p".repeat(130));
        let bytes = gz(|b| {
            b.append_pax_extensions([("path", long.as_bytes())])
                .unwrap();
            let mut h = tar::Header::new_ustar();
            h.set_size(1);
            h.set_mode(0o644);
            h.set_entry_type(EntryType::Regular);
            h.set_path("files/short").unwrap();
            h.set_cksum();
            b.append(&h, &b"x"[..]).unwrap();
        });
        assert!(
            read(&bytes)
                .unwrap()
                .files
                .contains_key(&long["files/".len()..])
        );
    }

    #[test]
    fn too_many_entries_are_rejected() {
        let bytes = gz(|b| {
            for i in 0..2_001 {
                add(b, &format!("files/f{i}"), b"");
            }
        });
        assert!(err(&bytes).contains("too many entries"));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(read(b"not a gzip").is_err());
    }
}
