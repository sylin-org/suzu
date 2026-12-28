//! Structural checks shared by setup, device validation and the ROM writer.
use super::{BoardSpec, ChipFamily, parse_chip_magic};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

fn word(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).context("truncated ESP image")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

// Returns the length including alignment, checksum and any appended SHA-256.
fn component(data: &[u8], chip: Option<u16>, patched_crc: bool) -> Result<usize> {
    let header = if chip.is_some() { 24 } else { 8 };
    ensure!(
        data.len() >= header + 8 && data[0] == 0xe9 && (1..=16).contains(&data[1]),
        "invalid ESP image header"
    );
    if let Some(id) = chip {
        ensure!(
            data[12..14] == id.to_le_bytes() && data[23] <= 1,
            "incompatible ESP image header"
        );
    }
    let mut pos = header;
    let mut checksum = 0xef;
    for i in 0..data[1] {
        let address = word(data, pos)?;
        let len = word(data, pos + 4)?;
        ensure!(
            address.checked_add(len).is_some(),
            "ESP segment address overflow"
        );
        pos += 8;
        let end = pos
            .checked_add(len as usize)
            .context("ESP segment overflow")?;
        let payload = data.get(pos..end).context("truncated ESP segment")?;
        // Arduino's elf2bin inserts the eboot length and CRC after the XOR.
        let skip = if patched_crc && i == 0 { 8 } else { 0 };
        for byte in payload.get(skip..).context("missing eboot CRC")? {
            checksum ^= byte;
        }
        pos = end;
    }
    let check = pos | 15;
    ensure!(
        data.get(check) == Some(&checksum) && data[pos..check].iter().all(|b| *b == 0),
        "invalid ESP segment checksum or padding"
    );
    pos = check + 1;
    if chip.is_some() && data[23] == 1 {
        ensure!(
            data.get(pos..pos + 32) == Some(&Sha256::digest(&data[..pos])[..]),
            "invalid ESP image digest"
        );
        pos += 32;
    }
    Ok(pos)
}

fn verify_eboot(data: &[u8]) -> Result<()> {
    ensure!(
        word(data, 0x1010)? as usize == data.len(),
        "incorrect eboot image length"
    );
    let mut crc = u32::MAX;
    for (i, &b) in data.iter().enumerate() {
        if !(0x1010..0x1018).contains(&i) {
            crc ^= u32::from(b) << 24;
        }
        for _ in 0..8 {
            crc = if crc & 0x80000000 != 0 {
                (crc << 1) ^ 0x04c11db7
            } else {
                crc << 1
            };
        }
    }
    ensure!(word(data, 0x1014)? == crc, "invalid eboot image CRC");
    Ok(())
}

pub(super) fn validate(spec: &BoardSpec, data: &[u8], offset: u32) -> Result<()> {
    let family = ChipFamily::from_magic(parse_chip_magic(
        spec.chip_magic
            .as_deref()
            .context("missing ESP chip magic")?,
    )?);
    let chip = match family {
        ChipFamily::Esp8266 => None,
        ChipFamily::Esp32 => Some(0),
        ChipFamily::Esp32S2 => Some(2),
        _ => anyhow::bail!("unsupported ESP image family"),
    };
    let end = u64::from(offset) + data.len() as u64;
    ensure!(
        offset.is_multiple_of(4096) && end <= 0x1000000,
        "invalid ESP flash offset or length"
    );
    let first = component(data, chip, false)?;
    match spec.id.as_str() {
        "esp32-tdisplay" => ensure!(
            chip == Some(0) && offset == 0x1000 && first <= 0x7000 && end <= 0x400000,
            "invalid T-Display layout"
        ),
        "esp8266-oled" => ensure!(
            chip.is_none() && offset == 0 && first <= 4096 && end <= 0x400000,
            "invalid OLED layout"
        ),
        _ if first == data.len() => return Ok(()),
        _ => {}
    }
    if chip.is_none() {
        ensure!(offset == 0 && first <= 4096, "invalid ESP8266 bootloader");
        verify_eboot(data)?;
        let app = &data[4096..];
        ensure!(
            component(app, None, true)? == app.len(),
            "unexpected ESP8266 trailing data"
        );
    } else {
        // The merged pack starts at flash 0x1000, with partitions at 0x8000
        // and the first application at 0x10000.
        ensure!(
            offset == 0x1000 && first <= 0x7000 && data.len() > 0xf000,
            "invalid merged ESP layout"
        );
        let table = &data[0x7000..0x8000];
        let mut limit = None;
        let mut last_end = 0x9000;
        for entry in table.as_chunks::<32>().0 {
            if entry[..2] == [0xeb, 0xeb] || entry[..2] == [0xff, 0xff] {
                break;
            }
            ensure!(entry[..2] == [0xaa, 0x50], "invalid ESP partition header");
            let start = word(entry, 4)?;
            let size = word(entry, 8)?;
            ensure!(
                start >= last_end && start.is_multiple_of(4096) && size > 0,
                "invalid ESP partition layout"
            );
            last_end = start.checked_add(size).context("ESP partition overflow")?;
            ensure!(last_end <= 0x400000, "partition exceeds board flash");
            if entry[2] == 0 && start == 0x10000 {
                limit = Some(last_end);
            }
        }
        ensure!(
            end <= u64::from(limit.context("missing ESP application partition")?),
            "ESP application exceeds partition"
        );
        let app = &data[0xf000..];
        ensure!(
            component(app, chip, false)? == app.len(),
            "unexpected ESP trailing data"
        );
    }
    Ok(())
}
