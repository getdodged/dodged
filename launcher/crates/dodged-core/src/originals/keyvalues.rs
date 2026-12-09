//! Bounded reader of Steam's KeyValues text (`libraryfolders.vdf`, app
//! manifests): limits on bytes, depth, tokens and string length; malformed
//! or ambiguous metadata is rejected.

use anyhow::{bail, ensure, Context, Result};
use std::{collections::BTreeMap, io::Read, path::Path};

use super::{open_pinned, resolve_source_root, DirectoryPins};

pub(super) const MAX_METADATA_BYTES: u64 = 1024 * 1024;
pub(super) const MAX_METADATA_DEPTH: usize = 16;
pub(super) const MAX_METADATA_TOKENS: usize = 65_536;
pub(super) const MAX_METADATA_STRING: usize = 4096;

// A small bounded KeyValues parser for local Steam metadata. It never follows
// includes, expands variables, executes commands, or treats metadata as code.
type KvObject = BTreeMap<String, KvValue>;
#[derive(Debug)]
pub(super) enum KvValue {
    Text(String),
    Object(KvObject),
}

pub(super) fn object<'a>(parent: &'a KvObject, key: &str) -> Option<&'a KvObject> {
    match parent.get(&key.to_ascii_lowercase())? {
        KvValue::Object(value) => Some(value),
        _ => None,
    }
}
pub(super) fn text_value<'a>(parent: &'a KvObject, key: &str) -> Option<&'a str> {
    match parent.get(&key.to_ascii_lowercase())? {
        KvValue::Text(value) => Some(value),
        _ => None,
    }
}

pub(super) fn read_metadata(path: &Path) -> Result<KvObject> {
    // Steam libraries may be moved through directory junctions. Resolve the
    // parent as for source roots; the metadata file itself must stay regular.
    let parent = resolve_source_root(path.parent().context("metadata has no parent")?)?;
    let _pins = DirectoryPins::root(&parent)?;
    let file = open_pinned(
        &parent.join(path.file_name().context("metadata has no filename")?),
        false,
    )?;
    ensure!(
        file.metadata()?.len() <= MAX_METADATA_BYTES,
        "Steam metadata too large"
    );
    let mut bytes = Vec::new();
    file.take(MAX_METADATA_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_METADATA_BYTES,
        "Steam metadata too large"
    );
    parse_keyvalues(std::str::from_utf8(&bytes).context("Steam metadata is not UTF-8")?)
}

#[derive(Debug)]
enum Token {
    Text(String),
    Open,
    Close,
}

struct KvParser<'a> {
    bytes: &'a [u8],
    offset: usize,
    tokens: usize,
}

pub(super) fn parse_keyvalues(text: &str) -> Result<KvObject> {
    ensure!(
        text.len() as u64 <= MAX_METADATA_BYTES,
        "Steam metadata too large"
    );
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    KvParser {
        bytes: text.as_bytes(),
        offset: 0,
        tokens: 0,
    }
    .parse_object(0, false)
}

impl KvParser<'_> {
    fn token(&mut self) -> Result<Option<Token>> {
        loop {
            while self
                .bytes
                .get(self.offset)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.offset += 1;
            }
            if self.bytes.get(self.offset..self.offset.saturating_add(2)) == Some(b"//") {
                while self.bytes.get(self.offset).is_some_and(|c| *c != b'\n') {
                    self.offset += 1;
                }
            } else {
                break;
            }
        }
        let Some(&first) = self.bytes.get(self.offset) else {
            return Ok(None);
        };
        self.tokens += 1;
        ensure!(
            self.tokens <= MAX_METADATA_TOKENS,
            "too many Steam metadata tokens"
        );
        self.offset += 1;
        match first {
            b'{' => Ok(Some(Token::Open)),
            b'}' => Ok(Some(Token::Close)),
            b'"' => {
                let mut value = Vec::new();
                loop {
                    let next = *self
                        .bytes
                        .get(self.offset)
                        .context("unterminated Steam metadata string")?;
                    self.offset += 1;
                    match next {
                        b'"' => break,
                        b'\\' => {
                            let escaped = *self
                                .bytes
                                .get(self.offset)
                                .context("unterminated Steam metadata escape")?;
                            self.offset += 1;
                            match escaped {
                                b'\\' | b'"' => value.push(escaped),
                                // Preserve unknown escapes rather than turning a
                                // literal Windows path (e.g. C:\new) into a newline.
                                other => {
                                    value.push(b'\\');
                                    value.push(other);
                                }
                            }
                        }
                        value_byte => value.push(value_byte),
                    }
                    ensure!(
                        value.len() <= MAX_METADATA_STRING,
                        "Steam metadata string too long"
                    );
                }
                ensure!(!value.contains(&0), "NUL in Steam metadata string");
                Ok(Some(Token::Text(String::from_utf8(value)?)))
            }
            _ => {
                let start = self.offset - 1;
                while self
                    .bytes
                    .get(self.offset)
                    .is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b'{' | b'}'))
                {
                    ensure!(
                        self.bytes[self.offset] != b'"',
                        "quote inside bare Steam metadata token"
                    );
                    self.offset += 1;
                    ensure!(
                        self.offset - start <= MAX_METADATA_STRING,
                        "Steam metadata token too long"
                    );
                }
                let value = std::str::from_utf8(&self.bytes[start..self.offset])?;
                ensure!(
                    !value.bytes().any(|c| c.is_ascii_control()) && !value.starts_with('#'),
                    "unsupported Steam metadata token"
                );
                Ok(Some(Token::Text(value.to_owned())))
            }
        }
    }

    fn parse_object(&mut self, depth: usize, nested: bool) -> Result<KvObject> {
        ensure!(
            depth <= MAX_METADATA_DEPTH,
            "Steam metadata nesting too deep"
        );
        let mut object = KvObject::new();
        loop {
            let key = match self.token()? {
                Some(Token::Text(key)) => key.to_ascii_lowercase(),
                Some(Token::Close) if nested => return Ok(object),
                None if !nested => return Ok(object),
                _ => bail!("malformed Steam metadata object"),
            };
            let value = match self.token()? {
                Some(Token::Text(value)) => KvValue::Text(value),
                Some(Token::Open) => KvValue::Object(self.parse_object(depth + 1, true)?),
                _ => bail!("missing Steam metadata value"),
            };
            ensure!(
                object.insert(key, value).is_none(),
                "duplicate Steam metadata key"
            );
        }
    }
}
