use std::collections::BTreeMap;

use super::tables::{SCALAR_COUNT, distinct_blocks, format_source, render_array, source_header};

const LEAF_SIZE: usize = 64;
const BRANCH_SIZE: usize = 64;

/// The generated arrays have rows of this length, because a longer row takes a line for each value.
const ROW_SIZE: usize = 16;

/// What each character becomes when its case changes. A character that stays the same has no entry.
pub(super) type Conversion = BTreeMap<u32, Vec<u32>>;

/// The tables of one conversion. A root and its branches lead from a character to its leaf.
struct ConversionTables {
    root: Vec<u8>,
    branches: Vec<u8>,
    /// For each character of a leaf, the change that applies to it.
    leaves: Vec<u8>,
    /// The first entry changes nothing. An entry with one number has the distance to the new character, and any other
    /// entry has all characters that take its place.
    changes: Vec<[u32; 3]>,
}

/// Writes the tables for the change to lower and to upper case.
pub(super) fn render([lower, upper]: [Conversion; 2], version: &str, revision: u32) -> String {
    let mut output = source_header(version, revision);

    output.push_str("module core.character;\n\n");

    for (name, conversion) in [("LOWERCASE", lower), ("UPPERCASE", upper)] {
        let tables = ConversionTables::new(&conversion);

        for (part, values) in [
            ("ROOT", &tables.root),
            ("BRANCHES", &tables.branches),
            ("LEAVES", &tables.leaves),
        ] {
            render_array(&mut output, &format!("{name}_{part}"), "u8", values, ROW_SIZE);
        }

        render_array(&mut output, &format!("{name}_CHANGES"), "u32", tables.changes.as_flattened(), 3);
    }

    format_source(&output)
}

impl ConversionTables {
    fn new(conversion: &Conversion) -> Self {
        let mut changes = vec![[0; 3]];
        let mut classes = BTreeMap::new();
        let mut scalars = vec![0u8; SCALAR_COUNT];

        for (scalar, characters) in conversion {
            let change = match characters.as_slice() {
                [character] => [character.wrapping_sub(*scalar), 0, 0],
                [first, second] => [*first, *second, 0],
                [first, second, third] => [*first, *second, *third],
                _ => panic!("U+{scalar:04X} becomes {} characters", characters.len()),
            };

            scalars[*scalar as usize] = *classes.entry(change).or_insert_with(|| {
                changes.push(change);

                u8::try_from(changes.len() - 1).expect("the number of a change of case must fit u8")
            });
        }

        let number = |index: usize| u8::try_from(index).expect("the number of a case table block must fit u8");

        let (leaf_numbers, leaves) = distinct_blocks::<_, LEAF_SIZE>(&scalars);

        let (root, branches) = distinct_blocks::<_, BRANCH_SIZE>(&leaf_numbers);

        Self {
            root: root.into_iter().map(number).collect(),
            branches: branches.into_iter().flatten().copied().map(number).collect(),
            leaves: leaves.into_iter().flatten().copied().collect(),
            changes,
        }
    }
}

/// Reads the change of each character from `UnicodeData.txt`, and from `SpecialCasing.txt` where one character becomes
/// several. A change that depends on the language or on the characters around isn't part of either conversion.
pub(super) fn conversions(unicode_data: &str, special_casing: &str) -> Result<[Conversion; 2], String> {
    let mut lower = Conversion::new();
    let mut upper = Conversion::new();

    for line in unicode_data.lines().filter(|line| !line.is_empty()) {
        let fields = line.split(';').collect::<Vec<_>>();

        let [scalar, .., simple_upper, simple_lower, _] = fields.as_slice() else {
            return Err(format!("invalid Unicode data line: {line}"));
        };

        let scalar = parse_scalar(scalar)?;

        for (conversion, character) in [(&mut lower, simple_lower), (&mut upper, simple_upper)] {
            if !character.is_empty() {
                conversion.insert(scalar, vec![parse_scalar(character)?]);
            }
        }
    }

    for line in special_casing.lines() {
        let definition = line.split('#').next().unwrap_or_default().trim();

        if definition.is_empty() {
            continue;
        }

        let fields = definition.split(';').map(str::trim).collect::<Vec<_>>();

        let [scalar, full_lower, _, full_upper, condition @ ..] = fields.as_slice() else {
            return Err(format!("invalid special casing line: {line}"));
        };

        if condition.iter().any(|condition| !condition.is_empty()) {
            continue;
        }

        let scalar = parse_scalar(scalar)?;

        for (conversion, characters) in [(&mut lower, full_lower), (&mut upper, full_upper)] {
            let characters = characters.split_whitespace().map(parse_scalar).collect::<Result<Vec<_>, _>>()?;

            if characters != [scalar] {
                conversion.insert(scalar, characters);
            }
        }
    }

    Ok([lower, upper])
}

fn parse_scalar(text: &str) -> Result<u32, String> {
    u32::from_str_radix(text, 16).map_err(|error| format!("invalid Unicode number {text}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{BRANCH_SIZE, ConversionTables, LEAF_SIZE, SCALAR_COUNT, conversions};
    use crate::standard_library::unicode::data::command::load_case_inputs;

    /// The characters that `tables` give for a character, read in the way that the standard library reads them.
    fn converted(tables: &ConversionTables, scalar: u32) -> Vec<u32> {
        let index = scalar as usize;
        let branch = usize::from(tables.root[index / LEAF_SIZE / BRANCH_SIZE]);
        let leaf = usize::from(tables.branches[branch * BRANCH_SIZE + index / LEAF_SIZE % BRANCH_SIZE]);
        let class = usize::from(tables.leaves[leaf * LEAF_SIZE + index % LEAF_SIZE]);

        match tables.changes[class] {
            [distance, 0, 0] => vec![scalar.wrapping_add(distance)],
            characters => characters.into_iter().filter(|character| *character != 0).collect(),
        }
    }

    #[test]
    fn every_character_becomes_what_the_pinned_data_says() {
        let root = xtask::workspace::root().expect("workspace must resolve");

        let [unicode_data, special_casing] = load_case_inputs(&root).expect("pinned data must load");

        let conversions =
            conversions(&unicode_data.contents, &special_casing.contents).expect("the pinned data must parse");

        for conversion in conversions {
            let tables = ConversionTables::new(&conversion);

            for scalar in 0..SCALAR_COUNT as u32 {
                let expected = conversion.get(&scalar).cloned().unwrap_or_else(|| vec![scalar]);

                assert_eq!(converted(&tables, scalar), expected, "U+{scalar:04X}");
            }
        }
    }

    #[test]
    fn a_change_with_a_condition_is_left_out() {
        let [lower, upper] = conversions(
            "0041;LATIN CAPITAL LETTER A;Lu;0;L;;;;;N;;;;0061;\n00DF;LATIN SMALL LETTER SHARP S;Ll;0;L;;;;;N;;;;;\n",
            "# Comment\n00DF; 00DF; 0053 0073; 0053 0053; # LATIN SMALL LETTER SHARP S\n0041; 0062; 0041; 0041; tr; #\n",
        )
        .expect("the lines are valid");

        assert_eq!(lower.into_iter().collect::<Vec<_>>(), [(0x41, vec![0x61])]);
        assert_eq!(upper.into_iter().collect::<Vec<_>>(), [(0xdf, vec![0x53, 0x53])]);
    }
}
