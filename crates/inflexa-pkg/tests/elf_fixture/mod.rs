//! A builder of minimal valid ELF64 little-endian files for the audit tests.

use goblin::elf::{Elf, dynamic, header, program_header};

pub struct Elf64Spec<'a> {
    pub e_type: u16,
    pub e_machine: u16,
    pub needed: &'a [&'a str],
    pub rpaths: &'a [&'a str],
    pub runpaths: &'a [&'a str],
    pub interp: Option<&'a str>,
}

pub fn build_elf64_le(spec: &Elf64Spec<'_>) -> Vec<u8> {
    build_elf64_le_dyn(spec, None, 0)
}

pub fn build_elf64_le_dyn(spec: &Elf64Spec<'_>, soname: Option<&str>, flags_1: u64) -> Vec<u8> {
    if spec.e_type == header::ET_REL {
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(header::ELFMAG);
        buf[header::EI_CLASS] = header::ELFCLASS64;
        buf[header::EI_DATA] = header::ELFDATA2LSB;
        buf[header::EI_VERSION] = header::EV_CURRENT;
        buf[16..18].copy_from_slice(&header::ET_REL.to_le_bytes());
        buf[18..20].copy_from_slice(&spec.e_machine.to_le_bytes());
        buf[20..24].copy_from_slice(&1u32.to_le_bytes());
        buf[52..54].copy_from_slice(&64u16.to_le_bytes());
        return buf;
    }

    let mut dynstr = vec![0u8];
    let mut add_str = |s: &str| -> u64 {
        let off = u64::try_from(dynstr.len()).expect("dynstr fits u64");
        dynstr.extend_from_slice(s.as_bytes());
        dynstr.push(0);
        off
    };

    let mut dyn_entries: Vec<(u64, u64)> = Vec::new();
    for lib in spec.needed {
        dyn_entries.push((dynamic::DT_NEEDED, add_str(lib)));
    }
    for rpath in spec.rpaths {
        dyn_entries.push((dynamic::DT_RPATH, add_str(rpath)));
    }
    for runpath in spec.runpaths {
        dyn_entries.push((dynamic::DT_RUNPATH, add_str(runpath)));
    }
    if let Some(soname) = soname {
        dyn_entries.push((dynamic::DT_SONAME, add_str(soname)));
    }
    if flags_1 != 0 {
        dyn_entries.push((dynamic::DT_FLAGS_1, flags_1));
    }

    let has_interp = spec.interp.is_some();
    let phnum: u16 = if has_interp { 3 } else { 2 };
    let ehdr_size = 64usize;
    let phdr_size = 56usize;
    let phdr_end = ehdr_size + usize::from(phnum) * phdr_size;

    let dyn_off = (phdr_end + 7) & !7;
    let dyn_count = dyn_entries.len() + 3;
    let dyn_size = dyn_count * 16;
    let strtab_off = dyn_off + dyn_size;
    let strtab_size = dynstr.len();

    let interp_bytes: Vec<u8> = spec
        .interp
        .map(|s| {
            let mut v = s.as_bytes().to_vec();
            v.push(0);
            v
        })
        .unwrap_or_default();
    let interp_off = strtab_off + strtab_size;
    let total_size = interp_off + interp_bytes.len();

    dyn_entries.push((
        dynamic::DT_STRTAB,
        u64::try_from(strtab_off).expect("strtab_off fits u64"),
    ));
    dyn_entries.push((
        dynamic::DT_STRSZ,
        u64::try_from(strtab_size).expect("strtab_size fits u64"),
    ));
    dyn_entries.push((dynamic::DT_NULL, 0));

    let mut buf = vec![0u8; total_size];

    buf[0..4].copy_from_slice(header::ELFMAG);
    buf[header::EI_CLASS] = header::ELFCLASS64;
    buf[header::EI_DATA] = header::ELFDATA2LSB;
    buf[header::EI_VERSION] = header::EV_CURRENT;
    buf[16..18].copy_from_slice(&spec.e_type.to_le_bytes());
    buf[18..20].copy_from_slice(&spec.e_machine.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[32..40].copy_from_slice(&64u64.to_le_bytes());
    buf[52..54].copy_from_slice(&64u16.to_le_bytes());
    buf[54..56].copy_from_slice(&56u16.to_le_bytes());
    buf[56..58].copy_from_slice(&phnum.to_le_bytes());

    let write_phdr = |buf: &mut [u8], idx: usize, p_type: u32, p_flags: u32, off: u64, sz: u64| {
        let base = ehdr_size + idx * phdr_size;
        buf[base..base + 4].copy_from_slice(&p_type.to_le_bytes());
        buf[base + 4..base + 8].copy_from_slice(&p_flags.to_le_bytes());
        buf[base + 8..base + 16].copy_from_slice(&off.to_le_bytes());
        buf[base + 16..base + 24].copy_from_slice(&off.to_le_bytes());
        buf[base + 24..base + 32].copy_from_slice(&off.to_le_bytes());
        buf[base + 32..base + 40].copy_from_slice(&sz.to_le_bytes());
        buf[base + 40..base + 48].copy_from_slice(&sz.to_le_bytes());
        buf[base + 48..base + 56].copy_from_slice(&0x1000u64.to_le_bytes());
    };

    write_phdr(
        &mut buf,
        0,
        program_header::PT_LOAD,
        program_header::PF_R | program_header::PF_X,
        0,
        u64::try_from(total_size).expect("total_size fits u64"),
    );
    write_phdr(
        &mut buf,
        1,
        program_header::PT_DYNAMIC,
        program_header::PF_R | program_header::PF_W,
        u64::try_from(dyn_off).expect("dyn_off fits u64"),
        u64::try_from(dyn_size).expect("dyn_size fits u64"),
    );
    if has_interp {
        write_phdr(
            &mut buf,
            2,
            program_header::PT_INTERP,
            program_header::PF_R,
            u64::try_from(interp_off).expect("interp_off fits u64"),
            u64::try_from(interp_bytes.len()).expect("interp_len fits u64"),
        );
    }

    for (i, (tag, val)) in dyn_entries.iter().enumerate() {
        let pos = dyn_off + i * 16;
        buf[pos..pos + 8].copy_from_slice(&tag.to_le_bytes());
        buf[pos + 8..pos + 16].copy_from_slice(&val.to_le_bytes());
    }
    buf[strtab_off..strtab_off + strtab_size].copy_from_slice(&dynstr);
    if has_interp {
        buf[interp_off..interp_off + interp_bytes.len()].copy_from_slice(&interp_bytes);
    }

    let parsed = Elf::parse(&buf).expect("fixture ELF64 must be valid for goblin::elf::Elf");
    assert_eq!(parsed.libraries, spec.needed);
    assert_eq!(parsed.rpaths, spec.rpaths);
    assert_eq!(parsed.runpaths, spec.runpaths);
    assert_eq!(parsed.soname, soname);
    buf
}

pub fn x86_64_elf(e_type: u16, needed: &[&str], rpaths: &[&str]) -> Vec<u8> {
    x86_64_elf_with_interp(
        e_type,
        needed,
        rpaths,
        (e_type == header::ET_EXEC).then_some("/lib64/ld-linux-x86-64.so.2"),
    )
}

pub fn x86_64_elf_with_interp(
    e_type: u16,
    needed: &[&str],
    rpaths: &[&str],
    interp: Option<&str>,
) -> Vec<u8> {
    build_elf64_le(&Elf64Spec {
        e_type,
        e_machine: header::EM_X86_64,
        needed,
        rpaths,
        runpaths: &[],
        interp,
    })
}
