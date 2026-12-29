use super::*;
use crate::{
    ecs::Component,
    fileloader::{ecs_asset::FalxComponent, world_format::cell_codec::MAP_VERSION},
    foundation::binary::sha256,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.numeric", version = 2, column)]
struct Numeric {
    kind: u8,
    value: f32,
    pair: [u16; 2],
    #[falx(transient)]
    cache: u64,
}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.marker", column = ColumnSchema::new(Encoding::Marker))]
struct Marker {}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.text", column = ColumnSchema::new(Encoding::Variable(validate_text)))]
struct Text {
    value: String,
}

fn validate_text(row: &[u8], _: &mut References<'_>) -> Result<()> {
    std::str::from_utf8(row).map_err(|_| Error("invalid UTF-8".into()))?;
    Ok(())
}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.target", column = ColumnSchema::new(Encoding::LocalRef))]
struct Target {
    id: u32,
}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.palette", column = PALETTE)]
struct Palette {
    color: u32,
}

const PALETTE: ColumnSchema = ColumnSchema {
    encoding: Encoding::SharedIndex("colors"),
    shared: &[SharedSchema {
        key: "colors",
        encoding: Encoding::fixed::<u32>(),
    }],
};

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "test.asset", column = ColumnSchema::new(Encoding::DependencyIndex))]
struct Asset {
    uid: AssetUid,
}

fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register::<Numeric>().unwrap();
    registry.register::<Marker>().unwrap();
    registry.register::<Text>().unwrap();
    registry.register::<Target>().unwrap();
    registry.register::<Palette>().unwrap();
    registry.register::<Asset>().unwrap();
    registry
}

fn numeric_batch() -> Batch<'static> {
    let values = [
        Numeric {
            kind: 1,
            value: 1.5,
            pair: [2, 3],
            cache: 101,
        },
        Numeric {
            kind: 2,
            value: -2.,
            pair: [4, 5],
            cache: 102,
        },
    ];
    Batch::fixed(vec![9, 2], &values).unwrap()
}

fn cell() -> CellColumns<'static> {
    CellColumns {
        owner: AssetUid::deterministic("world", "columns"),
        uid: AssetUid::deterministic("cell", "columns"),
        cell_id: CellId::PERSISTENT,
        local_offset: Transform {
            translation: [1., 2., 3.],
            ..Default::default()
        },
        name: "demo".into(),
        dependencies: vec![],
        shared: vec![],
        batches: vec![numeric_batch()],
    }
}

fn mixed() -> CellColumns<'static> {
    let mut cell = cell();
    cell.dependencies.push(Dependency {
        uid: AssetUid::deterministic("test", "resource"),
        digest: sha256(b"resource-v1"),
        kind: ResourceKind::Behavior,
        estimated_bytes: 4096,
    });
    cell.shared.push(SharedBlock {
        component: Palette::KEY,
        key: "colors",
        rows: 2,
        data: pack_fixed(&[0xabcdef_u32, 0x123456]).unwrap().into(),
    });
    cell.batches[0].columns.extend([
        Column::new(Target::KEY, pack_fixed(&[33_u32, 9]).unwrap()),
        Column::new(Text::KEY, pack_variable(&["水".as_bytes(), b""]).unwrap()),
        Column::new(Marker::KEY, vec![]),
    ]);
    cell.batches.push(Batch {
        ids: vec![33],
        columns: vec![
            Column::new(Palette::KEY, 1_u32.to_le_bytes().to_vec()),
            Column::new(Asset::KEY, 0_u32.to_le_bytes().to_vec()),
        ],
    });
    cell
}

const FILE: &str = "demo/cell0";

#[test]
fn numeric_only_uses_production_little_endian_format() {
    let mut registry = Registry::default();
    registry.register::<Numeric>().unwrap();
    let source = cell();
    let raw = source.encode(&registry).unwrap();
    assert_eq!(&raw[..8], CELL_ASSET_MAGIC);
    assert_eq!(&raw[8..12], &8_u32.to_le_bytes());
    assert_eq!(MAP_VERSION, 8);
    let mut old = raw.clone();
    old[8..12].copy_from_slice(&7u32.to_le_bytes());
    assert!(
        CellColumns::decode(FILE, &old, &registry)
            .unwrap_err()
            .to_string()
            .contains("rebuild")
    );
    let decoded = CellColumns::decode(FILE, &raw, &registry).unwrap();
    assert_eq!(decoded, source);
    assert!(decoded.shared.is_empty());
    let batch = &decoded.batches[0];
    assert_eq!(batch.columns.len(), 1);
    let column = &batch.columns[0];
    assert!(matches!(column.data, Cow::Borrowed(_)));
    assert_eq!(&column.data[..9], &[1, 0, 0, 192, 63, 2, 0, 3, 0]);
    assert_eq!(column.data.len(), 18);
    assert_eq!(batch.payload_bytes(), 2 * (4 + 9));
    // 48-byte frame, 144-byte directory (including IDs), 18 numeric bytes.
    assert_eq!(raw.len(), 48 + 144 + 18);
    let rows = column.read_fixed::<Numeric>().unwrap();
    assert_eq!(
        rows[0],
        Numeric {
            kind: 1,
            value: 1.5,
            pair: [2, 3],
            cache: 0
        }
    );
    assert_eq!(rows[1].value, -2.);
    assert_eq!(decoded.encode(&registry).unwrap(), raw);
    println!(
        "numeric: {} rows, 8 ID bytes, 18 column bytes, 0 shared bytes, {} total",
        batch.ids.len(),
        raw.len()
    );
}

#[test]
fn mixed_batches_allow_forward_local_references_and_unordered_columns() {
    let registry = registry();
    let mut source = mixed();
    for _ in 0..2 {
        let raw = source.encode(&registry).unwrap();
        let decoded = CellColumns::decode(FILE, &raw, &registry).unwrap();
        assert_eq!(decoded, source);
        let columns = &decoded.batches[0].columns;
        let text = columns.iter().find(|c| c.key == Text::KEY).unwrap();
        let rows: Vec<_> = variable_rows(&text.data, 2).unwrap().collect();
        assert_eq!(rows, ["水".as_bytes(), b""]);
        assert!(
            columns
                .iter()
                .find(|c| c.key == Marker::KEY)
                .unwrap()
                .data
                .is_empty()
        );
        source.batches[0].columns.reverse();
    }
}

#[test]
fn empty_cell_and_entities_without_components_have_no_shared_or_business_columns() {
    let registry = Registry::default();
    let mut source = cell();
    source.batches.clear();
    for _ in 0..2 {
        let raw = source.encode(&registry).unwrap();
        assert_eq!(CellColumns::decode(FILE, &raw, &registry).unwrap(), source);
        source.batches.push(Batch {
            ids: vec![1],
            columns: vec![],
        });
    }
}

// Recompute the digest so malformed bodies exercise the directory checks.
const BODY: usize = 48;

fn put(bytes: &mut [u8], pos: usize, value: u32) {
    bytes[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
}

fn word(bytes: &[u8], pos: usize) -> usize {
    u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize
}

// Shared owners appear before the component columns. Use the last occurrence
// in the directory, immediately before the entry's four u32s.
fn entry(bytes: &[u8], key: &str) -> usize {
    bytes[..BODY + word(bytes, BODY)]
        .windows(key.len())
        .rposition(|s| s == key.as_bytes())
        .unwrap()
        + key.len()
}

fn payload(bytes: &[u8], key: &str) -> usize {
    BODY + word(bytes, BODY) + word(bytes, entry(bytes, key) + 8)
}

fn rejects(mut raw: Vec<u8>, expected: &[&str]) {
    let digest = sha256(&raw[BODY..]);
    raw[16..BODY].copy_from_slice(&digest);
    let error = CellColumns::decode(FILE, &raw, &registry())
        .unwrap_err()
        .to_string();
    assert!(error.contains(FILE), "{error}");
    for needle in expected {
        assert!(error.contains(needle), "missing {needle:?} in {error}");
    }
}

#[test]
fn truncated_files_bad_headers_and_unsupported_versions_are_rejected() {
    let registry = registry();
    let raw = mixed().encode(&registry).unwrap();
    for end in 0..raw.len() {
        let err = CellColumns::decode(FILE, &raw[..end], &registry).unwrap_err();
        assert!(err.to_string().contains(FILE), "{end}: {err}");
    }
    for pos in [0, 8, 12, 16] {
        let mut bad = raw.clone();
        bad[pos] ^= 1;
        assert!(CellColumns::decode(FILE, &bad, &registry).is_err());
    }
    let mut nil = raw.clone();
    nil[BODY + 4..BODY + 20].fill(0);
    rejects(nil, &["owner"]);
    let mut bad = raw;
    put(&mut bad, BODY, u32::MAX);
    rejects(bad, &["directory"]);
}

#[test]
fn unknown_required_type_version_and_encoding_identify_the_column() {
    let raw = mixed().encode(&registry()).unwrap();
    let pos = entry(&raw, Numeric::KEY);
    let mut bad = raw.clone();
    bad[pos - 1] = b'X';
    rejects(bad, &["batch 0", "test.numeriX", "unknown"]);
    for (offset, error) in [(0, "version"), (4, "encoding"), (12, "length")] {
        let mut bad = raw.clone();
        put(&mut bad, pos + offset, 0);
        rejects(bad, &["batch 0", Numeric::KEY, error]);
    }
}

#[test]
fn counts_cannot_overflow_or_claim_unavailable_rows() {
    let raw = cell().encode(&registry()).unwrap();
    let key = entry(&raw, Numeric::KEY) - Numeric::KEY.len() - 4;
    // One batch with two IDs, preceded by dependency, block and batch counts.
    let rows = key - 8 - 4 - 4;
    for (pos, error) in [
        (rows - 12, "dependency"),
        (rows - 8, "shared"),
        (rows - 4, "batch"),
        (rows, "batch 0"),
        (rows + 4, "batch 0"),
    ] {
        let mut bad = raw.clone();
        put(&mut bad, pos, u32::MAX);
        rejects(bad, &[error]);
    }
    let mut bad = raw;
    put(&mut bad, rows + 12, 9);
    rejects(bad, &["batch 0", "duplicate entity"]);
}

#[test]
fn duplicate_column_keys_and_overlapping_ranges_are_rejected_across_batches_and_tables() {
    let raw = mixed().encode(&registry()).unwrap();
    let first = entry(&raw, Target::KEY);
    let second = entry(&raw, Marker::KEY);
    let mut duplicate = raw.clone();
    duplicate.copy_within(
        first - Target::KEY.len()..first + 16,
        second - Marker::KEY.len(),
    );
    rejects(duplicate, &["batch 0", "duplicate", Target::KEY]);
    let numeric = entry(&raw, Numeric::KEY);
    for other in [Target::KEY, Asset::KEY, "colors"] {
        let mut bad = raw.clone();
        let offset = entry(&bad, other) + 8;
        put(&mut bad, offset, (word(&raw, numeric + 8) + 8) as u32);
        rejects(bad, &["overlap", other]);
    }
    for (value, error) in [(1, "align"), (u32::MAX - 7, "range")] {
        let mut bad = raw.clone();
        put(&mut bad, numeric + 8, value);
        rejects(bad, &["batch 0", Numeric::KEY, error]);
    }
}

#[test]
fn scalar_variable_local_shared_and_dependency_values_are_checked() {
    let raw = mixed().encode(&registry()).unwrap();
    for (key, delta, value, reason) in [
        (Numeric::KEY, 1, f32::NAN.to_bits(), "nonfinite"),
        (Text::KEY, 4, u32::MAX, "offset"),
        (Target::KEY, 0, 44, "entity"),
        (Palette::KEY, 0, 2, "colors"),
        (Asset::KEY, 0, 1, "dependency"),
    ] {
        let mut bad = raw.clone();
        put(&mut bad, payload(&raw, key) + delta, value);
        rejects(bad, &["batch", key, reason]);
    }
    let mut bad = raw.clone();
    bad[payload(&raw, Text::KEY) + 12] = 0xff;
    rejects(bad, &[Text::KEY, "UTF-8"]);
}

#[test]
fn writer_rejects_missing_unused_and_unregistered_tables_and_bad_shapes() {
    let registry = registry();
    let mut source = mixed();
    let table = source.shared.pop().unwrap();
    let error = source.encode(&registry).unwrap_err().to_string();
    assert!(
        error.contains("batch 1") && error.contains("colors"),
        "{error}"
    );
    let mut source = cell();
    source.shared.push(table);
    assert!(
        source
            .encode(&registry)
            .unwrap_err()
            .to_string()
            .contains("unused")
    );
    source.shared[0].component = Target::KEY;
    assert!(
        source
            .encode(&registry)
            .unwrap_err()
            .to_string()
            .contains("colors")
    );
    source.shared.clear();
    source.batches[0].columns[0].data = Cow::Borrowed(&[]);
    assert!(source.encode(&registry).is_err());
    source.batches[0].columns.clear();
    source.batches[0].ids.clear();
    assert!(source.encode(&registry).is_err());
}

#[test]
fn marker_variable_and_local_columns_roundtrip_on_their_own() {
    let registry = registry();
    let mut source = cell();
    for only in [
        Column::new(Marker::KEY, vec![]),
        Column::new(Text::KEY, pack_variable(&[b"", b""]).unwrap()),
        Column::new(Target::KEY, pack_fixed(&[2_u32, 9]).unwrap()),
    ] {
        source.batches[0].columns = vec![only];
        let raw = source.encode(&registry).unwrap();
        assert_eq!(CellColumns::decode(FILE, &raw, &registry).unwrap(), source);
    }
}

#[test]
fn directory_order_does_not_imply_payload_order() {
    let registry = registry();
    let mut source = mixed();
    let mut raw = source.encode(&registry).unwrap();
    let a = entry(&raw, Target::KEY) - Target::KEY.len();
    let b = entry(&raw, Marker::KEY) - Marker::KEY.len();
    for i in 0..Target::KEY.len() + 16 {
        raw.swap(a + i, b + i);
    }
    let digest = sha256(&raw[BODY..]);
    raw[16..BODY].copy_from_slice(&digest);
    source.batches[0].columns.swap(1, 3);
    assert_eq!(CellColumns::decode(FILE, &raw, &registry).unwrap(), source);
}

#[test]
fn registration_distinguishes_authoring_only_and_invalid_column_schemas() {
    #[derive(Component, FalxComponent, Serialize, Deserialize)]
    #[falx(key = "test.numeric")]
    struct AuthoringOnly {
        number: u32,
    }

    #[derive(Component, FalxComponent, Serialize, Deserialize)]
    #[falx(key = "test.bad", column = ColumnSchema::new(Encoding::SharedIndex("missing")))]
    struct BadSchema {
        value: u32,
    }

    let raw = cell().encode(&registry()).unwrap();
    let mut other = Registry::default();
    other.register::<AuthoringOnly>().unwrap();
    let err = CellColumns::decode(FILE, &raw, &other)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("batch 0") && err.contains("test.numeric") && err.contains("schema"),
        "{err}"
    );
    assert!(other.register::<BadSchema>().is_err());
    assert!(other.get(BadSchema::KEY).is_err());
    let descriptor = serde_json::to_value(registry().get(Numeric::KEY).unwrap()).unwrap();
    assert_eq!(descriptor["version"], 2);
    assert!(descriptor.get("column").is_none());
    assert!(descriptor.get("component_type").is_none());
}

#[test]
fn shared_block_count_version_and_dependency_metadata_are_checked() {
    let raw = mixed().encode(&registry()).unwrap();
    let info = entry(&raw, "colors");
    let rows = info - "colors".len() - 8;
    for (pos, value, reason) in [
        (rows, u32::MAX, "length"),
        (rows, 0, "empty"),
        (info, 2, "version"),
        (info + 4, 0, "encoding"),
    ] {
        let mut bad = raw.clone();
        put(&mut bad, pos, value);
        rejects(bad, &["shared", Palette::KEY, "colors", reason]);
    }
    // Before the single shared block, the dependency ends with kind and byte estimate.
    let shared_count = rows - Palette::KEY.len() - 8;
    let mut bad = raw;
    put(&mut bad, shared_count - 12, u32::MAX);
    rejects(bad, &["dependency 0", "resource kind"]);
}

#[test]
fn batch_ids_are_nonzero_and_unique_across_batches() {
    let raw = mixed().encode(&registry()).unwrap();
    let last_id = entry(&raw, Palette::KEY) - Palette::KEY.len() - 8;
    for id in [0, 9] {
        let mut bad = raw.clone();
        put(&mut bad, last_id, id);
        rejects(bad, &["batch 1", "entity"]);
    }
}

#[test]
fn fixed_row_width_and_variable_offset_counts_are_bounded() {
    assert!(variable_rows(&[], usize::MAX).is_err());
    assert!(variable_rows(&[], u32::MAX as usize).is_err());
    let mut source = cell();
    let registry = registry();
    source.batches[0].columns[0].data.to_mut().pop();
    let err = source.encode(&registry).unwrap_err().to_string();
    assert!(
        err.contains("batch 0") && err.contains(Numeric::KEY) && err.contains("length"),
        "{err}"
    );
    let mut raw = cell().encode(&registry).unwrap();
    let pos = entry(&raw, Numeric::KEY);
    put(&mut raw, pos + 12, 17);
    rejects(raw, &["batch 0", Numeric::KEY, "length"]);
}
