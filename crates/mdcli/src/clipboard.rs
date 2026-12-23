//! Clipboard interrogation for the Phase 1 spike.
//!
//! `dump` answers "what does Teams actually put on the clipboard?" and `capture` turns an answer
//! into a fixture. Between them they are how `docs/clipboard-findings.md` gets filled in — nothing
//! in that document may be written from documentation or memory, only from running these.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// How long to wait before each retry of opening the clipboard.
///
/// Mirrors `src-tauri/src/clipboard/open.rs`. `clipboard_win::Clipboard::new_attempts` retries with
/// `Sleep(0)`, which finishes all its attempts in under a millisecond and absorbs no real
/// contention — and a `just clipdump` that fails whenever clipboard history is mid-snapshot would
/// look like a Teams finding rather than what it is.
#[cfg(windows)]
const BACKOFF_MS: &[u64] = &[5, 10, 20, 30, 40, 50, 50, 50, 50, 50, 50, 50, 50];

/// Bytes of a payload to show in a preview before truncating.
const PREVIEW_LIMIT: usize = 600;

/// Locate `tests/fixtures/` relative to the workspace root.
fn fixture_root() -> Result<PathBuf> {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(std::path::Path::parent)
        .context("locating workspace root")?;
    Ok(root.join("tests").join("fixtures"))
}

#[cfg(windows)]
mod imp {
    use super::{fixture_root, BACKOFF_MS, PREVIEW_LIMIT};

    use anyhow::{bail, Context, Result};
    use clipboard_win::{formats, raw, Clipboard};

    /// A single clipboard format, read into memory.
    struct Entry {
        id: u32,
        name: String,
        bytes: Vec<u8>,
    }

    /// Everything one open/close cycle yields.
    struct Snapshot {
        entries: Vec<Entry>,
        /// The `HTML Format` payload with its CF_HTML header stripped, when one was present.
        ///
        /// Read here rather than by the caller because `raw::get_html` requires the clipboard to
        /// be open, and the guard below closes it on the way out.
        html_fragment: Option<String>,
    }

    /// Read every format currently on the clipboard.
    ///
    /// Done inside one open/close cycle: Windows allows a single owner at a time, so re-opening
    /// per format would let another process swap the contents underneath us mid-enumeration.
    fn read_all() -> Result<Snapshot> {
        let mut opened = Clipboard::new();
        for &delay in BACKOFF_MS {
            if opened.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(delay));
            opened = Clipboard::new();
        }
        let _guard = opened.map_err(|e| {
            anyhow::anyhow!(
                "could not open the clipboard: another application kept it locked ({e})"
            )
        })?;

        let ids: Vec<u32> = raw::EnumFormats::new().collect();
        let mut entries = Vec::with_capacity(ids.len());
        let mut html_fragment = None;

        for id in ids {
            let name = raw::format_name_big(id).unwrap_or_else(|| format!("<unnamed {id}>"));
            let mut bytes = Vec::new();
            // A format can be advertised and still fail to read (delayed rendering, or an owner
            // that died). Record it rather than aborting the whole dump.
            match raw::get_vec(id, &mut bytes) {
                Ok(_) => {}
                Err(e) => {
                    entries.push(Entry {
                        id,
                        name: format!("{name}  [unreadable: {e}]"),
                        bytes: Vec::new(),
                    });
                    continue;
                }
            }
            if name == "HTML Format" {
                let mut fragment = Vec::new();
                if raw::get_html(id, &mut fragment).is_ok() {
                    html_fragment = Some(
                        String::from_utf8_lossy(&fragment)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            entries.push(Entry { id, name, bytes });
        }
        Ok(Snapshot {
            entries,
            html_fragment,
        })
    }

    /// Decode a payload to text if the format is text-shaped.
    fn decode(entry: &Entry) -> Option<String> {
        match entry.id {
            // CF_UNICODETEXT is UTF-16LE.
            formats::CF_UNICODETEXT => {
                // As before, a trailing byte cannot form a UTF-16 code unit.
                let (pairs, _) = entry.bytes.as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().copied().map(u16::from_le_bytes).collect();
                Some(String::from_utf16_lossy(&units))
            }
            formats::CF_TEXT | formats::CF_OEMTEXT => {
                Some(String::from_utf8_lossy(&entry.bytes).into_owned())
            }
            // Registered formats (HTML Format, Rich Text Format, and the app-specific ones Teams
            // publishes) are byte strings; UTF-8 is the overwhelmingly common encoding.
            id if id >= 0xC000 => {
                let text = String::from_utf8_lossy(&entry.bytes);
                let printable = text
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n' || *c == '\r' || *c == '\t')
                    .count();
                // Only treat it as text if it mostly is; otherwise it is a binary blob.
                (text.chars().count() > 0 && printable * 10 >= text.chars().count() * 9)
                    .then(|| text.into_owned())
            }
            _ => None,
        }
    }

    fn trim_nul(s: &str) -> &str {
        s.trim_end_matches('\0')
    }

    pub fn dump() -> Result<()> {
        let entries = read_all()?.entries;
        if entries.is_empty() {
            println!("The clipboard is empty.");
            return Ok(());
        }

        println!("{} format(s) on the clipboard:\n", entries.len());
        for e in &entries {
            println!("─── {} ─── id {} ─── {} bytes", e.name, e.id, e.bytes.len());
            match decode(e) {
                Some(text) => {
                    let text = trim_nul(&text);
                    if text.len() > PREVIEW_LIMIT {
                        let cut = (0..=PREVIEW_LIMIT)
                            .rev()
                            .find(|i| text.is_char_boundary(*i))
                            .unwrap_or(0);
                        println!("{}\n… [{} more bytes]", &text[..cut], text.len() - cut);
                    } else {
                        println!("{text}");
                    }
                }
                None => println!("[binary]"),
            }
            println!();
        }
        Ok(())
    }

    pub fn capture(name: &str) -> Result<()> {
        if name.is_empty() || name.contains(['/', '\\', '.', ':']) {
            bail!("fixture name must be a simple directory name, got {name:?}");
        }

        let Snapshot {
            entries,
            html_fragment,
        } = read_all()?;
        if entries.is_empty() {
            bail!("the clipboard is empty — copy something from Teams first");
        }

        let dir = fixture_root()?.join(name);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;

        let find = |want: &str| entries.iter().find(|e| e.name == want);
        let mut wrote: Vec<&str> = Vec::new();

        // The raw CF_HTML block, header and all: the header itself is evidence.
        if let Some(entry) = find("HTML Format") {
            let raw_text = decode(entry).unwrap_or_default();
            let raw_text = trim_nul(&raw_text);
            std::fs::write(dir.join("raw-cf-html.txt"), raw_text)?;
            wrote.push("raw-cf-html.txt");
        }

        // And the fragment on its own, which is what the parser actually consumes.
        if let Some(fragment) = &html_fragment {
            std::fs::write(dir.join("source.html"), fragment)?;
            wrote.push("source.html");
        }

        if let Some(entry) = find("Rich Text Format") {
            if let Some(text) = decode(entry) {
                std::fs::write(dir.join("source.rtf"), trim_nul(&text))?;
                wrote.push("source.rtf");
            }
        }

        if let Some(entry) = entries.iter().find(|e| e.id == formats::CF_UNICODETEXT) {
            if let Some(text) = decode(entry) {
                std::fs::write(dir.join("source.txt"), trim_nul(&text))?;
                wrote.push("source.txt");
            }
        }

        let formats_seen = entries
            .iter()
            .map(|e| format!("- `{}` (id {}, {} bytes)", e.name, e.id, e.bytes.len()))
            .collect::<Vec<_>>()
            .join("\n");

        std::fs::write(
            dir.join("notes.md"),
            format!(
                "# {name}\n\n\
                 **Source:** captured from the clipboard on {date}.\n\n\
                 **Copied from:** _(Teams Desktop / Teams Web — fill this in, with the version)_\n\n\
                 **What this proves:** _(fill this in)_\n\n\
                 ## Formats present at capture time\n\n{formats_seen}\n",
                name = name,
                date = today(),
                formats_seen = formats_seen,
            ),
        )?;
        wrote.push("notes.md");

        println!(
            "Captured {} format(s) into {}",
            entries.len(),
            dir.display()
        );
        for f in wrote {
            println!("  {f}");
        }
        println!("\nNow fill in the 'Copied from' and 'What this proves' lines in notes.md.");
        Ok(())
    }

    /// Today's date, without pulling in a date crate for one string.
    fn today() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let days = secs / 86_400;
        // Civil-from-days, Howard Hinnant's algorithm.
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        format!("{y:04}-{m:02}-{d:02}")
    }

    #[test]
    fn unicode_clipboard_decodes_only_complete_little_endian_units() {
        let read = |bytes| {
            decode(&Entry {
                id: formats::CF_UNICODETEXT,
                name: String::new(),
                bytes,
            })
        };
        let mut bytes: Vec<u8> = "A東京🦀"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(read(bytes.clone()).as_deref(), Some("A東京🦀"));
        bytes.push(0xff);
        assert_eq!(read(bytes).as_deref(), Some("A東京🦀"));
        assert_eq!(read(vec![0x00, 0xd8]).as_deref(), Some("�"));
        assert_eq!(read(vec![0xff]).as_deref(), Some(""));
        assert_eq!(read(Vec::new()).as_deref(), Some(""));
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::{bail, Result};

    pub fn dump() -> Result<()> {
        bail!("clipboard inspection is implemented for Windows only (see docs/adr/0001)")
    }

    pub fn capture(_name: &str) -> Result<()> {
        bail!("clipboard capture is implemented for Windows only (see docs/adr/0001)")
    }
}

/// Print every format currently on the clipboard, with a decoded preview.
pub fn dump() -> Result<()> {
    imp::dump()
}

/// Save the current clipboard contents as a new fixture directory.
pub fn capture(name: &str) -> Result<()> {
    imp::capture(name)
}
