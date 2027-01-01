use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bray_base::lowercase_hex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::text::normalize_line_endings;
use xtask::workspace;

use super::case;
use super::tables::{PROPERTY_NAMES, Tables};

const VERSION: &str = "18.0.0";
const GENERATOR_REVISION: u32 = 1;
const INPUT_ROOT: &str = "standard-library/targets/unicode/18.0.0";
/// The generated sources, below the root of the standard library packages.
const TABLE_OUTPUT: &str = "core/src/runtime/character/unicode_tables.bray";
const CASE_OUTPUT: &str = "core/src/character/case_tables.bray";
const PACKAGE_ROOT: &str = "standard-library";
const METADATA_OUTPUT: &str = "standard-library/targets/unicode/metadata.json";

pub(in crate::standard_library) fn run(mut arguments: impl Iterator<Item = String>) -> Result<(), String> {
    if arguments.next().as_deref() != Some("generate") {
        return Err("expected `unicode generate [--check]`".to_owned());
    }

    let check = match arguments.next().as_deref() {
        None => false,
        Some("--check") => true,
        Some(argument) => return Err(format!("unexpected argument: {argument}")),
    };

    xtask::command::reject_trailing_argument(arguments)?;

    generate(check)
}

pub(in crate::standard_library) fn verify() -> Result<(), String> {
    generate(true)
}

pub(in crate::standard_library) fn verify_source(source: &Path) -> Result<(), String> {
    verify()?;

    let root = workspace::root()?.join(PACKAGE_ROOT);

    for output in [TABLE_OUTPUT, CASE_OUTPUT] {
        let path = source.join(output);

        // Minimal source-only bundles may omit the tables entirely.
        if !path
            .try_exists()
            .map_err(|error| workspace::io_error("inspect", &path, error))?
        {
            continue;
        }

        let expected_path = root.join(output);

        let expected =
            std::fs::read(&expected_path).map_err(|error| workspace::io_error("read", &expected_path, error))?;

        check_outputs(&[(path, expected)])?;
    }

    Ok(())
}

fn generate(check: bool) -> Result<(), String> {
    let root = workspace::root()?;
    let inputs = load_inputs(&root)?;
    let case_inputs = load_case_inputs(&root)?;

    let [unicode_data, special_casing] = &case_inputs;

    let conversions = case::conversions(&unicode_data.contents, &special_casing.contents)?;
    let tables = Tables::new(&load_properties(&inputs)?);
    let table = tables.render(VERSION, GENERATOR_REVISION);
    let case_table = case::render(conversions, VERSION, GENERATOR_REVISION);
    let metadata = render_metadata(inputs.iter().chain(&case_inputs), &tables, [&table, &case_table])?;
    let packages = root.join(PACKAGE_ROOT);

    let outputs = [
        (packages.join(TABLE_OUTPUT), table.into_bytes()),
        (packages.join(CASE_OUTPUT), case_table.into_bytes()),
        (root.join(METADATA_OUTPUT), metadata),
    ];

    if check {
        check_outputs(&outputs)
    } else {
        synchronize_outputs(&outputs)
    }
}

/// Reads the characters with each property, in the order of `PROPERTY_NAMES`.
pub(super) fn load_properties([core, list, numeric]: &[Input; 3]) -> Result<[Vec<(u32, u32)>; 7], String> {
    Ok([
        property_ranges(&core.contents, &["Alphabetic"])?,
        property_ranges(&numeric.contents, &["Decimal", "Digit", "Numeric"])?,
        property_ranges(&list.contents, &["White_Space"])?,
        property_ranges(&core.contents, &["Lowercase"])?,
        property_ranges(&core.contents, &["Uppercase"])?,
        property_ranges(&core.contents, &["Cased"])?,
        property_ranges(&core.contents, &["Case_Ignorable"])?,
    ])
}

pub(in crate::standard_library) fn table_payloads() -> Result<Vec<Vec<u8>>, String> {
    let root = workspace::root()?;

    Ok(Tables::new(&load_properties(&load_inputs(&root)?)?).payloads())
}

pub(super) struct Input {
    name: &'static str,
    pub(super) contents: String,
    digest: String,
}

pub(super) fn load_inputs(root: &Path) -> Result<[Input; 3], String> {
    [
        (
            "DerivedCoreProperties.txt",
            "09c928886a178fcafd93c29e4bd59073a058e5a100b716d425cb563ab50f68c9",
        ),
        (
            "PropList.txt",
            "f438f532e8737bb8a2702126cdf9c4af5e357c58c7acf9d9eb2fc7c1a1d955d6",
        ),
        (
            "DerivedNumericType.txt",
            "3dade4d96bd00d71b10022bf70b370090f3ca947f977ad4dc2854e06c4d074f6",
        ),
    ]
    .map(|(name, digest)| load_input(root, name, digest))
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?
    .try_into()
    .map_err(|_| "Unicode input inventory is incomplete".to_owned())
}

/// Loads the files that say what a character becomes when its case changes.
pub(super) fn load_case_inputs(root: &Path) -> Result<[Input; 2], String> {
    Ok([
        load_input(
            root,
            "UnicodeData.txt",
            "0736451de439ae7baf1425136617da495e09ee5afbe6e394374db7009ea08950",
        )?,
        load_input(
            root,
            "SpecialCasing.txt",
            "8538dea57c184f1ef3783885ea79677b10f6efa06423717157e63712f14d1ad2",
        )?,
    ])
}

fn load_input(root: &Path, name: &'static str, expected_digest: &str) -> Result<Input, String> {
    let path = root.join(INPUT_ROOT).join(name);
    let bytes = std::fs::read(&path).map_err(|error| workspace::io_error("read", &path, error))?;

    let contents = String::from_utf8(normalize_line_endings(&bytes).into_owned())
        .map_err(|error| format!("{} is not UTF-8: {error}", path.display()))?;

    let digest = lowercase_hex(&Sha256::digest(contents.as_bytes()));

    if digest != expected_digest {
        return Err(format!("pinned Unicode input digest mismatch: {name}"));
    }

    Ok(Input { name, contents, digest })
}

pub(super) fn property_ranges(contents: &str, properties: &[&str]) -> Result<Vec<(u32, u32)>, String> {
    let mut ranges = Vec::new();

    for line in contents.lines() {
        let definition = line.split('#').next().unwrap_or_default().trim();

        if definition.is_empty() {
            continue;
        }

        let Some((range, property)) = definition.split_once(';') else {
            return Err(format!("invalid Unicode data line: {line}"));
        };

        if !properties.contains(&property.trim()) {
            continue;
        }

        ranges.push(parse_range(range.trim())?);
    }

    ranges.sort_unstable();

    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());

    for (start, end) in ranges {
        if let Some((_, previous_end)) = merged.last_mut()
            && start <= previous_end.saturating_add(1)
        {
            *previous_end = (*previous_end).max(end);
        } else {
            merged.push((start, end));
        }
    }

    Ok(merged)
}

fn parse_range(value: &str) -> Result<(u32, u32), String> {
    let (start, end) = value.split_once("..").unwrap_or((value, value));

    let start =
        u32::from_str_radix(start, 16).map_err(|error| format!("invalid Unicode range start {start}: {error}"))?;

    let end = u32::from_str_radix(end, 16).map_err(|error| format!("invalid Unicode range end {end}: {error}"))?;

    if start > end || end > 0x10_ffff {
        return Err(format!("invalid Unicode range {value}"));
    }

    Ok((start, end))
}

#[derive(Serialize)]
struct Metadata<'a> {
    format: u32,
    unicode_version: &'a str,
    generator_revision: u32,
    tables_sha256: String,
    case_tables_sha256: String,
    table_bytes: BTreeMap<&'a str, usize>,
    inputs: Vec<MetadataInput<'a>>,
}

#[derive(Serialize)]
struct MetadataInput<'a> {
    name: &'a str,
    sha256: &'a str,
}

fn render_metadata<'a>(
    inputs: impl Iterator<Item = &'a Input>,
    tables: &Tables,
    [source, case_source]: [&str; 2],
) -> Result<Vec<u8>, String> {
    let metadata = Metadata {
        format: 1,
        unicode_version: VERSION,
        generator_revision: GENERATOR_REVISION,
        tables_sha256: lowercase_hex(&Sha256::digest(source.as_bytes())),
        case_tables_sha256: lowercase_hex(&Sha256::digest(case_source.as_bytes())),
        table_bytes: ["root", "branches"]
            .into_iter()
            .chain(PROPERTY_NAMES)
            .zip(tables.payloads().iter().map(Vec::len))
            .collect(),
        inputs: inputs
            .map(|input| MetadataInput { name: input.name, sha256: &input.digest })
            .collect(),
    };

    let mut output = serde_json::to_vec_pretty(&metadata).map_err(|error| error.to_string())?;

    output.push(b'\n');

    Ok(output)
}

fn check_outputs(outputs: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let mut stale = Vec::new();

    for (path, expected) in outputs {
        match std::fs::read(path) {
            Ok(actual) if normalize_line_endings(&actual) == normalize_line_endings(expected) => {}
            Ok(_) => stale.push(path.display().to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => stale.push(path.display().to_string()),
            Err(error) => return Err(workspace::io_error("read", path, error)),
        }
    }

    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!("generated Unicode output is stale: {}", stale.join(", ")))
    }
}

fn synchronize_outputs(outputs: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    for (path, contents) in outputs {
        let parent = path.parent().ok_or_else(|| format!("{} has no parent", path.display()))?;

        std::fs::create_dir_all(parent).map_err(|error| workspace::io_error("create", parent, error))?;

        match std::fs::read(path) {
            Ok(existing) if existing == *contents => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(workspace::io_error("read", path, error)),
        }

        std::fs::write(path, contents).map_err(|error| workspace::io_error("write", path, error))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{INPUT_ROOT, check_outputs, generate, load_input, parse_range, property_ranges, verify_source};

    #[test]
    fn alternate_source_bundles_cannot_publish_modified_unicode_tables() {
        let directory = xtask::workspace::temporary_directory();

        let path = directory.path().join("core/src/runtime/character/unicode_tables.bray");

        std::fs::create_dir_all(path.parent().expect("table has a parent"))
            .expect("scratch source root must be writable");

        std::fs::write(&path, "modified").expect("scratch table must be writable");

        assert!(verify_source(directory.path()).is_err());
    }

    #[test]
    fn changed_pinned_inputs_are_rejected_before_generation() {
        let directory = xtask::workspace::temporary_directory();
        let root = directory.path().join(INPUT_ROOT);

        std::fs::create_dir_all(&root).expect("scratch input root must be writable");

        std::fs::write(root.join("PropList.txt"), "0020 ; White_Space\n").expect("scratch input must be writable");

        assert!(
            load_input(
                directory.path(),
                "PropList.txt",
                "f438f532e8737bb8a2702126cdf9c4af5e357c58c7acf9d9eb2fc7c1a1d955d6"
            )
            .is_err()
        );
    }

    #[test]
    fn selected_properties_are_parsed_and_adjacent_ranges_are_merged() {
        let ranges = property_ranges(
            "0041..005A ; Alphabetic # letters\n005B ; Other\n0061..007A ; Alphabetic\n005F..0060 ; Alphabetic\n",
            &["Alphabetic"],
        )
        .expect("properties must parse");

        assert_eq!(ranges, [(0x41, 0x5a), (0x5f, 0x7a)]);
    }

    #[test]
    fn scalar_and_interval_ranges_are_supported() {
        assert_eq!(parse_range("0020"), Ok((0x20, 0x20)));
        assert_eq!(parse_range("0030..0039"), Ok((0x30, 0x39)));
        assert!(parse_range("110000").is_err());
        assert!(parse_range("0021..0020").is_err());
    }

    #[test]
    fn checked_in_tables_and_metadata_are_fresh() {
        generate(true).expect("Unicode outputs must match pinned inputs and generator");
    }

    #[test]
    fn missing_or_modified_outputs_are_rejected() {
        let directory = xtask::workspace::temporary_directory();
        let path = directory.path().join("metadata.json");
        let outputs = [(path.clone(), b"expected".to_vec())];

        assert!(check_outputs(&outputs).is_err());
        std::fs::write(path, "modified").expect("scratch output must be writable");
        assert!(check_outputs(&outputs).is_err());
    }
}
