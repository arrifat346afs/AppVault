//! Read ELF and SquashFS data without running the image or mounting it.
use anyhow::{Context, Result, bail, ensure};
use object::{Object, ObjectSection};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug)]
pub struct Inspection {
    pub format: u8,
    pub architecture: String,
    pub offset: u64,
    pub update_info: Option<String>,
}

pub fn validate(path: &Path) -> Result<Inspection> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut header = [0u8; 64];
    file.read_exact(&mut header)
        .context("Truncated ELF header")?;
    ensure!(
        &header[..4] == b"\x7fELF" && &header[8..10] == b"AI",
        "Not an AppImage (ELF/AppImage signatures missing)"
    );
    let format = header[10];
    ensure!(
        format == 1 || format == 2,
        "Unsupported AppImage format {format}"
    );
    ensure!(header[4] == 1 || header[4] == 2, "Invalid ELF class");
    ensure!(header[5] == 1 || header[5] == 2, "Invalid ELF byte order");
    let little = header[5] == 1;
    let number = |bytes: &[u8]| -> u64 {
        if little {
            bytes
                .iter()
                .enumerate()
                .fold(0, |n, (i, b)| n | ((*b as u64) << (8 * i)))
        } else {
            bytes.iter().fold(0, |n, b| (n << 8) | *b as u64)
        }
    };
    let (shoff, entsize, count) = if header[4] == 2 {
        (
            number(&header[40..48]),
            number(&header[58..60]),
            number(&header[60..62]),
        )
    } else {
        (
            number(&header[32..36]),
            number(&header[46..48]),
            number(&header[48..50]),
        )
    };
    let arch = match number(&header[18..20]) {
        62 => "x86_64",
        183 => "aarch64",
        3 => "i686",
        40 => "arm",
        243 => "riscv64",
        _ => "unknown",
    }
    .to_owned();
    ensure!(
        matches!(number(&header[16..18]), 2 | 3),
        "ELF is not executable"
    );
    ensure!(
        count > 0 && count <= 65535 && entsize >= if header[4] == 2 { 64 } else { 40 },
        "Unsupported ELF section table"
    );
    let table_end = shoff
        .checked_add(entsize.checked_mul(count).context("ELF overflow")?)
        .context("ELF overflow")?;
    ensure!(
        table_end <= len && table_end <= 32 * 1024 * 1024,
        "ELF section table exceeds inspection limit"
    );
    file.seek(SeekFrom::Start(0))?;
    let mut prefix = vec![0; table_end as usize];
    file.read_exact(&mut prefix)?;
    let elf = object::File::parse(prefix.as_slice()).context("Malformed ELF")?;
    let last = (shoff + entsize * (count - 1)) as usize;
    let section = &prefix[last..last + entsize as usize];
    let (off, size) = if header[4] == 2 {
        (number(&section[24..32]), number(&section[32..40]))
    } else {
        (number(&section[16..20]), number(&section[20..24]))
    };
    let offset = table_end.max(off.checked_add(size).context("ELF section overflow")?);
    let update_info = elf
        .section_by_name(".upd_info")
        .and_then(|s| s.file_range())
        .and_then(|(o, n)| {
            if n > 65536 || o.checked_add(n)? > len {
                return None;
            }
            file.seek(SeekFrom::Start(o)).ok()?;
            let mut data = vec![0; n as usize];
            file.read_exact(&mut data).ok()?;
            let data = data.split(|b| *b == 0).next()?;
            String::from_utf8(data.to_vec())
                .ok()
                .filter(|s| !s.is_empty())
        });
    if format == 2 {
        ensure!(
            offset.checked_add(96).is_some_and(|end| end <= len),
            "Missing SquashFS payload"
        );
        file.seek(SeekFrom::Start(offset))?;
        let mut sb = [0; 96];
        file.read_exact(&mut sb)?;
        ensure!(
            &sb[..4] == b"hsqs",
            "Missing SquashFS signature at ELF payload boundary"
        );
        let u32le = |i| u32::from_le_bytes(sb[i..i + 4].try_into().unwrap());
        ensure!(
            u16::from_le_bytes([sb[28], sb[29]]) == 4,
            "Unsupported SquashFS version"
        );
        ensure!(
            u32le(4) > 0 && u32le(4) <= 200_000,
            "SquashFS inode limit exceeded"
        );
        ensure!(
            (4096..=1_048_576).contains(&u32le(12)) && u32le(12).is_power_of_two(),
            "Invalid SquashFS block size"
        );
        let used = u64::from_le_bytes(sb[40..48].try_into().unwrap());
        ensure!(
            used >= 96 && used <= len - offset,
            "Truncated SquashFS filesystem"
        );
    } else {
        file.seek(SeekFrom::Start(32769))?;
        let mut magic = [0; 5];
        file.read_exact(&mut magic)?;
        if &magic != b"CD001" {
            bail!("Invalid Type 1 ISO filesystem");
        }
    }
    Ok(Inspection {
        format,
        architecture: arch,
        offset,
        update_info,
    })
}
