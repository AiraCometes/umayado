use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek};
use std::path::Path;

use crate::json;

const UINT32: u32 = 4;
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const DEFAULT_ALIGNMENT: u32 = 32;
const MAX_DIMENSIONS: u32 = 8;
const MAX_KEPT_TEXT: u64 = 1024;
const SIDECAR_MAX_BYTES: u64 = 256 * 1024;
const SHA256_NAME_LEN: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Header {
    pub name: Option<String>,
    pub organization: Option<String>,
    pub version: Option<String>,
    pub file_type: Option<u32>,
    pub task: Option<String>,
    pub license: Option<String>,
    pub source_url: Option<String>,
    pub repo_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sidecar {
    pub license: Option<String>,
    pub source_url: Option<String>,
    pub runtime: Option<String>,
    pub format: Option<String>,
}

struct SidecarDocument {
    sidecar: Sidecar,
    file_name: Option<String>,
}

pub(crate) fn read_sidecar(model: &Path) -> Option<Sidecar> {
    let parent = model.parent()?;
    let file_name = model.file_name()?.to_str()?;
    let beside = parent.join(format!("{file_name}.meta.json"));
    if beside.is_file() {
        let document = read_sidecar_document(&beside)?;
        if document
            .file_name
            .as_deref()
            .is_some_and(|claimed| claimed != file_name)
        {
            return None;
        }
        return Some(document.sidecar);
    }
    if let Some(folder) = parent
        .file_name()
        .and_then(|folder| folder.to_str())
        .filter(|folder| is_sha256_name(folder))
    {
        let hashed = parent.join(format!("{folder}.json"));
        if hashed.is_file() {
            let document = read_sidecar_document(&hashed)?;
            match document.file_name.as_deref() {
                Some(claimed) if claimed == file_name => return Some(document.sidecar),
                Some(_) => return None,
                None if sole_gguf(parent) => return Some(document.sidecar),
                None => return None,
            }
        }
    }
    let mut matched = None;
    for entry in fs::read_dir(parent).ok()?.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if !is_sha256_name(stem) || !path.is_file() {
            continue;
        }
        let Some(document) = read_sidecar_document(&path) else {
            continue;
        };
        if document.file_name.as_deref() != Some(file_name) {
            continue;
        }
        if matched.is_some() {
            return None;
        }
        matched = Some(document.sidecar);
    }
    matched
}

fn sole_gguf(parent: &Path) -> bool {
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    let mut found = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
            && path.is_file()
        {
            if found {
                return false;
            }
            found = true;
        }
    }
    found
}

fn read_sidecar_document(path: &Path) -> Option<SidecarDocument> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(SIDECAR_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > SIDECAR_MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    parse_sidecar_document(text)
}

#[cfg(test)]
pub(crate) fn parse_sidecar_str(text: &str) -> Option<Sidecar> {
    parse_sidecar_document(text).map(|document| document.sidecar)
}

fn parse_sidecar_document(text: &str) -> Option<SidecarDocument> {
    let value = json::parse(text)?;
    if value.get("schema")?.as_f64()? != 1.0 {
        return None;
    }
    let sidecar = Sidecar {
        license: sidecar_text(&value, "license")?,
        source_url: sidecar_text(&value, "source")?,
        runtime: sidecar_text(&value, "runtime")?,
        format: sidecar_text(&value, "format")?,
    };
    let file_name = match value.get("file") {
        None | Some(json::Value::Null) => None,
        Some(file @ json::Value::Object(_)) => sidecar_text(file, "name")?,
        Some(_) => return None,
    };
    let provenance_file = match value.get("provenance") {
        None | Some(json::Value::Null) => None,
        Some(provenance @ json::Value::Object(_)) => sidecar_text(provenance, "file")?,
        Some(_) => return None,
    };
    let file_name = match (file_name, provenance_file) {
        (Some(file), Some(provenance)) if file != provenance => return None,
        (Some(file), _) => Some(file),
        (None, Some(provenance)) => Some(provenance),
        (None, None) => None,
    };
    Some(SidecarDocument { sidecar, file_name })
}

fn sidecar_text(value: &json::Value, key: &str) -> Option<Option<String>> {
    match value.get(key) {
        None | Some(json::Value::Null) => Some(None),
        Some(json::Value::String(text)) => {
            if text.len() as u64 > MAX_KEPT_TEXT || text.chars().any(char::is_control) {
                return None;
            }
            Some((!text.trim().is_empty()).then(|| text.clone()))
        }
        Some(_) => None,
    }
}

fn is_sha256_name(text: &str) -> bool {
    text.len() == SHA256_NAME_LEN && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn read_header(file: &File) -> io::Result<Header> {
    header_from(BufReader::new(file), file.metadata()?.len())
}

fn header_from<R: Read + Seek>(mut bytes: BufReader<R>, len: u64) -> io::Result<Header> {
    bytes.rewind()?;
    Reader { bytes, at: 0, len }.header()
}

fn damaged(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn cut_short() -> io::Error {
    damaged("ファイルが途中で切れています")
}

struct Reader<R> {
    bytes: BufReader<R>,
    at: u64,
    len: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn header(&mut self) -> io::Result<Header> {
        if self.len < 4 || &self.array::<4>()? != b"GGUF" {
            return Err(damaged("GGUF ファイルではありません"));
        }
        if !matches!(self.u32()?, 2 | 3) {
            return Err(damaged("対応していない GGUF の版です"));
        }
        let tensors = self.u64()?;
        let keys = self.u64()?;

        let mut header = Header::default();
        let mut alignment = DEFAULT_ALIGNMENT;
        for _ in 0..keys {
            let len = self.u64()?;
            let key = if len <= MAX_KEPT_TEXT {
                self.text(len)?
            } else {
                self.skip(len)?;
                String::new()
            };
            let kind = self.u32()?;
            match (key.as_str(), kind) {
                ("general.name", STRING) => header.name = self.label()?,
                ("general.organization", STRING) => header.organization = self.label()?,
                ("general.version", STRING) => header.version = self.label()?,
                ("speech.task", STRING) => header.task = self.label()?,
                ("general.license", STRING) => header.license = self.label()?,
                ("general.source.url", STRING) => header.source_url = self.label()?,
                ("general.source.repo_url", STRING) => header.repo_url = self.label()?,
                ("general.file_type", UINT32) => header.file_type = Some(self.u32()?),
                ("general.alignment", UINT32) => alignment = self.u32()?,
                _ => self.skip_value(kind)?,
            }
        }

        let mut last = None;
        for _ in 0..tensors {
            self.skip_string()?;
            let dimensions = self.u32()?;
            if dimensions > MAX_DIMENSIONS {
                return Err(damaged("テンソルの次元数が不正です"));
            }
            self.skip(u64::from(dimensions) * 8 + 4)?;
            last = last.max(Some(self.u64()?));
        }
        if !alignment.is_power_of_two() {
            return Err(damaged("データの配置が不正です"));
        }
        if last.is_some_and(|last| !starts_inside(self.at, alignment, last, self.len)) {
            return Err(cut_short());
        }
        Ok(header)
    }

    fn label(&mut self) -> io::Result<Option<String>> {
        let len = self.u64()?;
        if len > MAX_KEPT_TEXT {
            return Err(damaged("モデルの名前や版が長すぎます"));
        }
        let text = self.text(len)?;
        if text.chars().any(char::is_control) {
            return Err(damaged("モデルの名前や版に制御文字があります"));
        }
        Ok(Some(text).filter(|text| !text.trim().is_empty()))
    }

    fn text(&mut self, len: u64) -> io::Result<String> {
        self.advance(len)?;
        let mut bytes = vec![0; len as usize];
        self.bytes.read_exact(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| damaged("文字列が UTF-8 ではありません"))
    }

    fn skip_value(&mut self, kind: u32) -> io::Result<()> {
        if kind == STRING {
            return self.skip_string();
        }
        if kind != ARRAY {
            return self.skip(scalar_size(kind)?);
        }
        let element = self.u32()?;
        let count = self.u64()?;
        if element == STRING {
            for _ in 0..count {
                self.skip_string()?;
            }
            return Ok(());
        }
        let bytes = count.checked_mul(scalar_size(element)?);
        self.skip(bytes.ok_or_else(cut_short)?)
    }

    fn skip_string(&mut self) -> io::Result<()> {
        let len = self.u64()?;
        self.skip(len)
    }

    fn skip(&mut self, bytes: u64) -> io::Result<()> {
        self.advance(bytes)?;
        let bytes = i64::try_from(bytes).map_err(|_| cut_short())?;
        self.bytes.seek_relative(bytes)
    }

    fn u32(&mut self) -> io::Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> io::Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.advance(N as u64)?;
        let mut bytes = [0; N];
        self.bytes.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn advance(&mut self, bytes: u64) -> io::Result<()> {
        self.at = self
            .at
            .checked_add(bytes)
            .filter(|end| *end <= self.len)
            .ok_or_else(cut_short)?;
        Ok(())
    }
}

fn scalar_size(kind: u32) -> io::Result<u64> {
    match kind {
        0 | 1 | 7 => Ok(1),
        2 | 3 => Ok(2),
        UINT32 | 5 | 6 => Ok(4),
        10..=12 => Ok(8),
        _ => Err(damaged("対応していない値の型があります")),
    }
}

fn starts_inside(header_end: u64, alignment: u32, offset: u64, len: u64) -> bool {
    let mask = u64::from(alignment) - 1;
    header_end
        .checked_add(mask)
        .and_then(|end| (end & !mask).checked_add(offset))
        .is_some_and(|start| start < len)
}

#[cfg(kani)]
#[kani::proof]
fn a_tensor_starts_inside_the_file_exactly_when_its_offset_does() {
    let (header_end, offset, len): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
    let shift: u32 = kani::any();
    kani::assume(shift < 32);
    let mask = (1_u128 << shift) - 1;
    let data = (u128::from(header_end) + mask) & !mask;
    let inside = starts_inside(header_end, 1 << shift, offset, len);
    assert!(data >= u128::from(header_end) && data & mask == 0);
    assert_eq!(inside, data + u128::from(offset) < u128::from(len));
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use proptest::prelude::*;
    use proptest::test_runner::Config;

    use super::*;

    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    fn read_bytes(bytes: &[u8]) -> io::Result<Header> {
        header_from(BufReader::new(Cursor::new(bytes)), bytes.len() as u64)
    }

    fn push_text(bytes: &mut Vec<u8>, text: &str) {
        bytes.extend((text.len() as u64).to_le_bytes());
        bytes.extend(text.as_bytes());
    }

    fn push_kv_string(bytes: &mut Vec<u8>, key: &str, value: &str) {
        push_text(bytes, key);
        bytes.extend(STRING.to_le_bytes());
        push_text(bytes, value);
    }

    fn expected_header() -> Header {
        Header {
            name: Some(String::from("asr")),
            organization: Some(String::from("org")),
            version: Some(String::from("v1")),
            file_type: Some(7),
            task: Some(String::from("recognition")),
            license: Some(String::from("MIT")),
            source_url: Some(String::from("https://example.test/model")),
            repo_url: Some(String::from("https://example.test/repo")),
        }
    }

    struct ValidHeader {
        bytes: Vec<u8>,
        data_offset: usize,
    }

    fn valid_header_bytes() -> ValidHeader {
        let mut bytes = b"GGUF\x03\0\0\0".to_vec();
        bytes.extend(1_u64.to_le_bytes());
        bytes.extend(11_u64.to_le_bytes());
        for (key, value) in [
            ("general.organization", "org"),
            ("general.name", "asr"),
            ("general.version", "v1"),
            ("speech.task", "recognition"),
            ("general.license", "MIT"),
            ("general.source.url", "https://example.test/model"),
            ("general.source.repo_url", "https://example.test/repo"),
        ] {
            push_kv_string(&mut bytes, key, value);
        }
        push_text(&mut bytes, "general.file_type");
        bytes.extend(UINT32.to_le_bytes());
        bytes.extend(7_u32.to_le_bytes());
        push_text(&mut bytes, "general.alignment");
        bytes.extend(UINT32.to_le_bytes());
        bytes.extend(DEFAULT_ALIGNMENT.to_le_bytes());
        push_text(&mut bytes, "skip.scalar");
        bytes.extend(10_u32.to_le_bytes());
        bytes.extend(42_u64.to_le_bytes());
        push_text(&mut bytes, "skip.array");
        bytes.extend(ARRAY.to_le_bytes());
        bytes.extend(5_u32.to_le_bytes());
        bytes.extend(2_u64.to_le_bytes());
        bytes.extend([1_u32, 2].map(u32::to_le_bytes).concat());

        push_text(&mut bytes, "tensor");
        bytes.extend(1_u32.to_le_bytes());
        bytes.extend(8_u64.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());

        let data_offset = bytes.len().next_multiple_of(DEFAULT_ALIGNMENT as usize);
        bytes.resize(data_offset, 0);
        bytes.extend([0xAB; 16]);
        ValidHeader { bytes, data_offset }
    }

    fn header_with_huge_field(variant: usize, huge: u64) -> Vec<u8> {
        let mut bytes = b"GGUF\x03\0\0\0".to_vec();
        match variant {
            0 => {
                bytes.extend(huge.to_le_bytes());
                bytes.extend(0_u64.to_le_bytes());
            }
            1 => {
                bytes.extend(0_u64.to_le_bytes());
                bytes.extend(huge.to_le_bytes());
            }
            2 => {
                bytes.extend(0_u64.to_le_bytes());
                bytes.extend(1_u64.to_le_bytes());
                bytes.extend(huge.to_le_bytes());
            }
            3 => {
                bytes.extend(0_u64.to_le_bytes());
                bytes.extend(1_u64.to_le_bytes());
                push_text(&mut bytes, "general.name");
                bytes.extend(STRING.to_le_bytes());
                bytes.extend(huge.to_le_bytes());
            }
            4 => {
                bytes.extend(0_u64.to_le_bytes());
                bytes.extend(1_u64.to_le_bytes());
                push_text(&mut bytes, "skip.array");
                bytes.extend(ARRAY.to_le_bytes());
                bytes.extend(5_u32.to_le_bytes());
                bytes.extend(huge.to_le_bytes());
            }
            5 => {
                bytes.extend(1_u64.to_le_bytes());
                bytes.extend(0_u64.to_le_bytes());
                push_text(&mut bytes, "t");
                bytes.extend(u32::MAX.to_le_bytes());
            }
            _ => {
                bytes.extend(1_u64.to_le_bytes());
                bytes.extend(0_u64.to_le_bytes());
                push_text(&mut bytes, "t");
                bytes.extend(1_u32.to_le_bytes());
                bytes.extend(8_u64.to_le_bytes());
                bytes.extend(0_u32.to_le_bytes());
                bytes.extend(huge.to_le_bytes());
                let aligned = bytes.len().next_multiple_of(DEFAULT_ALIGNMENT as usize);
                bytes.resize(aligned + 1, 0);
            }
        }
        bytes
    }

    fn header_is_well_formed(header: &Header) -> bool {
        [
            header.name.as_deref(),
            header.organization.as_deref(),
            header.version.as_deref(),
            header.task.as_deref(),
            header.license.as_deref(),
            header.source_url.as_deref(),
            header.repo_url.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(|text| {
            !text.is_empty()
                && text.len() <= MAX_KEPT_TEXT as usize
                && !text.chars().any(char::is_control)
                && !text.trim().is_empty()
        })
    }

    #[test]
    fn the_base_header_parses_as_written() {
        let base = valid_header_bytes();
        let Ok(header) = read_bytes(&base.bytes) else {
            unreachable!("the base header was refused");
        };
        assert_eq!(header, expected_header());
        assert!(header_is_well_formed(&header));
    }

    #[test]
    fn every_truncation_of_the_base_header_is_refused_until_the_weights() {
        let base = valid_header_bytes();
        for cut in 0..=base.bytes.len() {
            if cfg!(miri) && cut > 12 && cut + 12 < base.data_offset && cut % 16 != 0 {
                continue;
            }
            let parsed = read_bytes(&base.bytes[..cut]);
            if cut <= base.data_offset {
                assert!(parsed.is_err(), "cut at {cut} parsed");
            } else {
                let Ok(header) = parsed else {
                    unreachable!("cut at {cut} was refused");
                };
                assert_eq!(header, expected_header(), "cut at {cut}");
            }
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn arbitrary_bytes_never_panic_and_keep_header_invariants(
            bytes in proptest::collection::vec(any::<u8>(), 0..512),
        ) {
            if let Ok(header) = read_bytes(&bytes) {
                prop_assert!(header_is_well_formed(&header));
                if let Some(code) = header.file_type {
                    prop_assert!(!crate::llama_ftype_name(code).is_empty());
                }
            }
        }

        #[test]
        fn arbitrary_body_behind_valid_magic_never_panics(
            body in proptest::collection::vec(any::<u8>(), 0..512),
            version in prop_oneof![Just(2_u32), Just(3_u32)],
        ) {
            let mut bytes = b"GGUF".to_vec();
            bytes.extend(version.to_le_bytes());
            bytes.extend(body);
            if let Ok(header) = read_bytes(&bytes) {
                prop_assert!(header_is_well_formed(&header));
            }
        }

        #[test]
        fn mutated_valid_magic_headers_never_panic(
            mutations in proptest::collection::vec((0_usize..1024, any::<u8>()), 1..8),
        ) {
            let mut base = valid_header_bytes();
            let body_len = base.bytes.len() - 4;
            for (at, byte) in mutations {
                base.bytes[4 + at % body_len] = byte;
            }
            if let Ok(header) = read_bytes(&base.bytes) {
                prop_assert!(header_is_well_formed(&header));
            }
        }

        #[test]
        fn truncated_valid_magic_headers_never_panic_and_keep_invariants(
            cut in 0_usize..1024,
        ) {
            let base = valid_header_bytes();
            let cut = cut % (base.bytes.len() + 1);
            match read_bytes(&base.bytes[..cut]) {
                Ok(header) => {
                    prop_assert!(cut > base.data_offset, "cut at {cut} parsed");
                    prop_assert_eq!(header, expected_header());
                }
                Err(_) => {
                    prop_assert!(cut <= base.data_offset, "cut at {cut} was refused");
                }
            }
        }

        #[test]
        fn huge_counts_and_lengths_are_refused(
            variant in 0_usize..7,
            huge in prop_oneof![
                Just(u64::MAX),
                Just(i64::MAX as u64),
                Just(1_u64 << 40),
            ],
        ) {
            let bytes = header_with_huge_field(variant, huge);
            prop_assert!(
                read_bytes(&bytes).is_err(),
                "variant {variant} with huge {huge} parsed"
            );
        }
    }
}
