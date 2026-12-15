//! Reads what a GGUF file says about itself, without its weights.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek};

const UINT32: u32 = 4;
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const DEFAULT_ALIGNMENT: u32 = 32;
const MAX_DIMENSIONS: u32 = 8;
const MAX_KEPT_TEXT: u64 = 1024;

/// The general keys of a file. No text is blank or holds a control character.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Header {
    pub name: Option<String>,
    pub organization: Option<String>,
    pub version: Option<String>,
    pub file_type: Option<u32>,
    pub task: Option<String>,
}

/// Reads the header of `file` from its start.
///
/// # Errors
///
/// `InvalidData` says in Japanese what is wrong with the file. Any other kind
/// is a failed read.
pub(crate) fn read_header(file: &File) -> io::Result<Header> {
    let mut bytes = BufReader::new(file);
    bytes.rewind()?;
    Reader {
        bytes,
        at: 0,
        len: file.metadata()?.len(),
    }
    .header()
}

fn damaged(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn cut_short() -> io::Error {
    damaged("ファイルが途中で切れています")
}

struct Reader<'a> {
    bytes: BufReader<&'a File>,
    at: u64,
    len: u64,
}

impl Reader<'_> {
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
            // The dimensions, then the 4-byte type.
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

    /// Claims the next `bytes` of the file, so that no length it gives can ask
    /// for more memory or more turns of a loop than the file has bytes.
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

/// Whether a tensor `offset` bytes into the data section starts inside a file
/// of `len` bytes, when its header ends at `header_end` and the data section
/// follows at the next multiple of `alignment`, a power of two.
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
