//! Read the files of `mongodump`, which are BSON documents one after another

use std::collections::HashMap;

use color_eyre::eyre::{OptionExt, bail};
use serde_json::{Map, Value};

/// Read all documents in a file of `mongodump`
pub fn read_documents(mut input: &[u8]) -> color_eyre::Result<Vec<Value>> {
    let mut documents = Vec::new();
    while !input.is_empty() {
        let document = read_document(&mut input, false)?;
        documents.push(document);
    }
    Ok(documents)
}

/// The start of every file of `mongodump --archive`
const ARCHIVE_START: [u8; 4] = 0x8199_e26d_u32.to_le_bytes();
/// Between the parts of an archive, where the length of a document would be
const ARCHIVE_SEPARATOR: [u8; 4] = [0xff; 4];

/// Read these collections of one database in a file of `mongodump --archive`
pub fn read_archive(
    mut input: &[u8],
    database: &str,
    names: &[&str],
) -> color_eyre::Result<HashMap<String, Vec<Value>>> {
    if take_array(&mut input)? != ARCHIVE_START {
        bail!("This is not an archive of mongodump, or it is compressed");
    }
    // About the dump, and the indexes of every collection
    while !take_separator(&mut input) {
        skip_document(&mut input)?;
    }

    // Every part has some documents of one collection, the last one of a collection is empty
    let mut collections: HashMap<String, Vec<Value>> = HashMap::new();
    let mut finished = Vec::new();
    while !input.is_empty() {
        let part = read_document(&mut input, false)?;
        let name = part["collection"].as_str().ok_or_eyre("No collection")?;
        let is_wanted = part["db"] == database && names.contains(&name);
        if is_wanted && part["EOF"] == true {
            finished.push(name.to_string());
        }
        while !take_separator(&mut input) {
            if is_wanted {
                let document = read_document(&mut input, false)?;
                collections
                    .entry(name.to_string())
                    .or_default()
                    .push(document);
            } else {
                skip_document(&mut input)?;
            }
        }
    }
    if let Some(name) = collections.keys().find(|name| !finished.contains(name)) {
        bail!("The archive ends before the end of {name}");
    }
    Ok(collections)
}

fn take_separator(input: &mut &[u8]) -> bool {
    let rest = input.strip_prefix(&ARCHIVE_SEPARATOR);
    *input = rest.unwrap_or(input);
    rest.is_some()
}

fn skip_document(input: &mut &[u8]) -> color_eyre::Result<()> {
    let length = take_length(input)?;
    take(input, length.checked_sub(4).ok_or_eyre("Wrong length")?)?;
    Ok(())
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> color_eyre::Result<&'a [u8]> {
    let (start, rest) = input
        .split_at_checked(length)
        .ok_or_eyre("The file is cut off")?;
    *input = rest;
    Ok(start)
}

fn take_array<const N: usize>(input: &mut &[u8]) -> color_eyre::Result<[u8; N]> {
    Ok(take(input, N)?.try_into()?)
}

fn take_length(input: &mut &[u8]) -> color_eyre::Result<usize> {
    Ok(usize::try_from(i32::from_le_bytes(take_array(input)?))?)
}

/// Text that ends with a zero
fn take_name(input: &mut &[u8]) -> color_eyre::Result<String> {
    let length = input.iter().position(|byte| *byte == 0);
    let name = take(input, length.ok_or_eyre("The file is cut off")?)?;
    take(input, 1)?;
    Ok(str::from_utf8(name)?.to_string())
}

/// Read a document, or an array: that is a document with the positions as names
fn read_document(input: &mut &[u8], is_array: bool) -> color_eyre::Result<Value> {
    let length = take_length(input)?;
    // The length counts itself, and there is a zero at the end
    let length = length.checked_sub(5).ok_or_eyre("Wrong length")?;
    let mut body = take(input, length)?;
    if take(input, 1)? != [0] {
        bail!("A document does not end where it should");
    }

    let (mut map, mut list) = (Map::new(), Vec::new());
    while !body.is_empty() {
        let kind = take(&mut body, 1)?[0];
        let name = take_name(&mut body)?;
        let value = read_value(kind, &mut body)?;
        if is_array {
            list.push(value);
        } else {
            map.insert(name, value);
        }
    }
    Ok(if is_array { list.into() } else { map.into() })
}

fn read_value(kind: u8, input: &mut &[u8]) -> color_eyre::Result<Value> {
    Ok(match kind {
        0x01 => match f64::from_le_bytes(take_array(input)?) {
            // Written by JavaScript, where every number is one of these
            number if number.fract() == 0.0 && number.abs() < (1_u64 << 53) as f64 => {
                (number as i64).into()
            }
            number => number.into(),
        },
        0x02 => {
            let length = take_length(input)?;
            let text = take(input, length)?;
            let text = text.strip_suffix(&[0]).ok_or_eyre("Text without an end")?;
            str::from_utf8(text)?.into()
        }
        0x03 => read_document(input, false)?,
        0x04 => read_document(input, true)?,
        // An ObjectId
        0x07 => {
            let id = take(input, 12)?;
            let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
            id.into()
        }
        0x08 => (take(input, 1)? != [0]).into(),
        // Undefined, which nobody should use anymore, and null
        0x06 | 0x0A => Value::Null,
        0x10 => i32::from_le_bytes(take_array(input)?).into(),
        // A date in milliseconds, or a number
        0x09 | 0x12 => i64::from_le_bytes(take_array(input)?).into(),
        // The old bot and UI never write the other ones
        _ => bail!("Unknown kind of value: {kind:#04x}"),
    })
}
