//! Decode linked resource records and check board memory limits.
use super::*;
use object::{Object, ObjectSection};

/// Inspect a linked ELF or hosted Mach-O artifact without filesystem access or target execution.
///
/// ELF metadata must remain outside loadable sections and segments.
/// Explicit regions check all load addresses and virtual allocations.
/// Missing regions leave physical bounds unproven.
pub fn inspect_artifact(
    bytes: &[u8],
    regions: &MemoryRegions,
) -> Result<ResourceManifest, InspectionError> {
    validate_regions(regions)?;
    let file = object::File::parse(bytes).map_err(|e| invalid(e.to_string()))?;
    if !matches!(
        file.kind(),
        object::ObjectKind::Executable | object::ObjectKind::Dynamic
    ) {
        return Err(invalid(
            "resource inspection requires a linked executable or shared library",
        ));
    }
    let (format, section_name) = match file.format() {
        object::BinaryFormat::Elf => ("ELF", SECTION),
        object::BinaryFormat::MachO => ("Mach-O", MACH_SECTION),
        _ => return Err(invalid("resource inspection requires ELF or Mach-O")),
    };
    let mut applications = Vec::new();
    let mut violations = Vec::new();
    let mut metadata_ranges = Vec::new();
    for section in file
        .sections()
        .filter(|s| s.name().ok() == Some(section_name))
    {
        if matches!(section.flags(), object::SectionFlags::Elf { sh_flags, .. } if sh_flags.contains(object::elf::SHF_ALLOC))
        {
            return Err(invalid(
                "resource metadata is loadable; link the Boomerang INFO section",
            ));
        }
        if let Some((offset, size)) = section.file_range() {
            metadata_ranges.push(range(offset, size)?);
        }
        let data = section.data().map_err(|e| invalid(e.to_string()))?;
        if data.is_empty() || data.len() % (WORDS * 8) != 0 {
            return Err(invalid("invalid resource record length"));
        }
        for record in data.as_chunks::<{ WORDS * 8 }>().0 {
            let words = record
                .as_chunks::<8>()
                .0
                .iter()
                .map(|word| {
                    let word = *word;
                    if file.is_little_endian() {
                        u64::from_le_bytes(word)
                    } else {
                        u64::from_be_bytes(word)
                    }
                })
                .collect::<Vec<_>>();
            applications.push(parse_record(&words, &mut violations, applications.len())?);
        }
    }
    if applications.is_empty() {
        return Err(invalid("missing Boomerang resource metadata"));
    }
    let memory = match file {
        object::File::Elf32(ref elf) => Some(elf_memory(
            elf,
            bytes,
            regions,
            &metadata_ranges,
            &mut violations,
        )?),
        object::File::Elf64(ref elf) => Some(elf_memory(
            elf,
            bytes,
            regions,
            &metadata_ranges,
            &mut violations,
        )?),
        _ => {
            if !regions.flash.is_empty() || !regions.ram.is_empty() {
                return Err(invalid("embedded memory regions require ELF"));
            }
            None
        }
    };
    Ok(ResourceManifest {
        schema_version: REPORT_SCHEMA_VERSION,
        format,
        applications,
        memory,
        stack_bound_proven: false,
        passed: violations.is_empty(),
        violations,
    })
}

/// Decode one application record and check its declared resource budgets.
fn parse_record(
    words: &[u64],
    violations: &mut Vec<String>,
    index: usize,
) -> Result<ApplicationResources, InspectionError> {
    if words[0] != MAGIC || words[1] != RECORD_VERSION || words[2] != WORDS as u64 {
        return Err(invalid("invalid resource record header"));
    }
    let budgets = ["state", "payload", "scratch"]
        .into_iter()
        .zip(words[3..6].iter().copied())
        .collect::<BTreeMap<_, _>>();
    let selections = SELECTIONS
        .into_iter()
        .zip(words[6..19].iter().copied())
        .collect();
    let mut layouts = BTreeMap::new();
    for (name, pair) in MEASUREMENTS.into_iter().zip(words[19..].as_chunks::<2>().0) {
        if !pair[1].is_power_of_two() || (name != "outputs" && pair[0] % pair[1] != 0) {
            return Err(invalid(format!("invalid {name} layout")));
        }
        layouts.insert(
            name,
            Layout {
                bytes: pair[0],
                align: pair[1],
            },
        );
    }
    let scratch = layouts["application"]
        .bytes
        .checked_sub(layouts["state"].bytes)
        .and_then(|v| v.checked_sub(layouts["payload"].bytes))
        .and_then(|v| v.checked_add(layouts["outputs"].bytes))
        .and_then(|v| v.checked_add(layouts["invocation_frame"].bytes))
        .ok_or_else(|| invalid("resource layout arithmetic overflow"))?;
    for (name, actual) in [
        ("state", layouts["state"].bytes),
        ("payload", layouts["payload"].bytes),
        ("scratch", scratch),
    ] {
        if actual > budgets[name] {
            violations.push(format!(
                "application {index} {name}: {actual} bytes exceeds {} bytes",
                budgets[name]
            ));
        }
    }
    Ok(ApplicationResources {
        budgets,
        selections,
        layouts,
        scratch_bytes: scratch,
    })
}

/// Compute a half-open byte range and reject address overflow.
fn range(start: u64, size: u64) -> Result<(u64, u64), InspectionError> {
    Ok((
        start,
        start
            .checked_add(size)
            .ok_or_else(|| invalid("memory range overflow"))?,
    ))
}
/// Check the board ranges before attributing any linked bytes.
fn validate_regions(regions: &MemoryRegions) -> Result<(), InspectionError> {
    let mut ranges = Vec::new();
    for region in regions.flash.iter().chain(&regions.ram) {
        if region.size == 0 {
            return Err(invalid("memory region is empty"));
        }
        ranges.push(range(region.start, region.size)?);
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err(invalid("memory regions overlap"));
    }
    Ok(())
}
/// Check whether a single board region contains the entire range.
fn contains(regions: &[MemoryRegion], (start, end): (u64, u64)) -> bool {
    let mut ranges = regions
        .iter()
        .map(|r| (r.start, r.start + r.size))
        .collect::<Vec<_>>();
    ranges.sort_unstable();
    let mut covered = start;
    for (region_start, region_end) in ranges {
        if region_start > covered {
            break;
        }
        covered = covered.max(region_end);
        if covered >= end {
            return true;
        }
    }
    false
}
/// Count overlapping bytes only once across all ranges.
fn union_bytes(mut ranges: Vec<(u64, u64)>) -> Result<u64, InspectionError> {
    ranges.sort_unstable();
    let mut total = 0u64;
    let mut previous = 0;
    for (start, end) in ranges {
        total = total
            .checked_add(end.saturating_sub(start.max(previous)))
            .ok_or_else(|| invalid("memory usage overflow"))?;
        previous = previous.max(end);
    }
    Ok(total)
}

/// Account for ELF load addresses and virtual memory separately.
fn elf_memory<'data, Elf>(
    file: &object::read::elf::ElfFile<'data, Elf>,
    bytes: &'data [u8],
    regions: &MemoryRegions,
    metadata: &[(u64, u64)],
    violations: &mut Vec<String>,
) -> Result<MemoryUsage, InspectionError>
where
    Elf: object::read::elf::FileHeader,
{
    use object::read::elf::ProgramHeader;
    let endian = file.endian();
    let checked = !regions.flash.is_empty() || !regions.ram.is_empty();
    let mut flash = Vec::new();
    let mut ram = Vec::new();
    let mut has_load = false;
    for segment in file.elf_program_headers() {
        if segment.p_type(endian) != object::elf::PT_LOAD {
            continue;
        }
        has_load = true;
        let file_size = segment.p_filesz(endian).into();
        let memory_size = segment.p_memsz(endian).into();
        if file_size > memory_size {
            return Err(invalid("ELF load segment exceeds its virtual allocation"));
        }
        let offset = segment.p_offset(endian).into();
        let file_range = range(offset, file_size)?;
        if file_range.1 > bytes.len() as u64 {
            return Err(invalid("ELF load segment exceeds artifact length"));
        }
        if file_size > 0
            && metadata
                .iter()
                .any(|r| r.0 < file_range.1 && file_range.0 < r.1)
        {
            return Err(invalid("resource metadata overlaps a load segment"));
        }
        if file_size > 0 {
            let physical = range(segment.p_paddr(endian).into(), file_size)?;
            if contains(&regions.flash, physical) {
                flash.push(physical);
            } else if checked && !contains(&regions.ram, physical) {
                violations.push(format!(
                    "uncovered load range {:#x}..{:#x}",
                    physical.0, physical.1
                ));
            }
        }
        if memory_size > 0 {
            let virtual_range = range(segment.p_vaddr(endian).into(), memory_size)?;
            if contains(&regions.ram, virtual_range) {
                ram.push(virtual_range);
            } else if checked && !contains(&regions.flash, virtual_range) {
                violations.push(format!(
                    "uncovered virtual range {:#x}..{:#x}",
                    virtual_range.0, virtual_range.1
                ));
            }
        }
    }
    if !has_load {
        return Err(invalid("linked ELF has no load segments"));
    }
    Ok(MemoryUsage {
        regions: regions.clone(),
        flash_bytes: checked.then_some(union_bytes(flash)?),
        ram_bytes: checked.then_some(union_bytes(ram)?),
        bounds_checked: checked,
    })
}
